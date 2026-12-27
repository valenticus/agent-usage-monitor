//! A provider CLI and everything it starts, owned by one Job Object.
//!
//! The child is created suspended, assigned to the job and only then resumed,
//! so no descendant can be started outside it. Closing the job handle (on drop
//! or when AUM itself dies) kills whatever is left, also after the direct child
//! (for example the `cmd.exe` shim) has already exited.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::Duration;

use tokio::process::{Child, Command};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

use crate::process_tools::CREATE_NO_WINDOW;

// Resumes a process created suspended; std does not expose its main thread.
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// Owns the job of one spawned process tree. Dropping it kills the tree.
pub struct ProcessTree(OwnedHandle);

/// Spawns `command` without a console window (AUM is a GUI-subsystem process)
/// inside a new job. Nothing keeps running when this returns an error.
pub fn spawn_in_tree(command: &mut Command) -> io::Result<(Child, ProcessTree)> {
    spawn_into(command, kill_on_close_job()?)
}

fn spawn_into(command: &mut Command, job: OwnedHandle) -> io::Result<(Child, ProcessTree)> {
    // kill_on_drop also disposes of the suspended child on the error paths.
    let child = command
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .spawn()?;
    let process = child
        .raw_handle()
        .ok_or_else(|| io::Error::other("spawned process has no handle"))?;
    // SAFETY: both handles are owned and open.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) } == 0 {
        let error = io::Error::last_os_error();
        eprintln!("PROCESS: could not assign the provider process to a job: {error}");
        return Err(error);
    }
    // SAFETY: the process handle is open and has full access.
    let status = unsafe { NtResumeProcess(process) };
    if status < 0 {
        return Err(io::Error::other(format!(
            "could not resume the provider process: NTSTATUS {status:#010x}"
        )));
    }
    Ok((child, ProcessTree(job)))
}

fn kill_on_close_job() -> io::Result<OwnedHandle> {
    // SAFETY: default security (not inheritable), no name.
    let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new handle that nothing else owns.
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    // SAFETY: all-zero is a valid "no limits" value of this plain C struct.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: pointer and size describe `limits`, matching the class.
    let set = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

impl ProcessTree {
    /// Kills every process of the tree and waits until none is left. The
    /// caller bounds the wait.
    pub(crate) async fn terminate(&self, child: &mut Child) -> io::Result<()> {
        // SAFETY: the job handle is owned and open.
        if unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        child.wait().await?;
        while self.active_processes()? != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(())
    }

    fn active_processes(&self) -> io::Result<u32> {
        // SAFETY: all-zero is a valid value of this plain C struct.
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: pointer and size describe `info`, matching the class.
        let queried = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of_val(&info) as u32,
                std::ptr::null_mut(),
            )
        };
        if queried == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.ActiveProcesses)
    }
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    use super::*;
    use crate::process_tools::{system_tool_path, terminate_child_tree};

    /// Every level inherits stdout, so end-of-file proves the tree is gone.
    fn cmd(arguments: &[&str]) -> Command {
        let mut command = Command::new(system_tool_path("cmd.exe").unwrap());
        command
            .args(["/d", "/c"])
            .args(arguments)
            .stdout(Stdio::piped());
        command
    }

    const LONG_PING: [&str; 4] = ["ping", "-n", "30", "127.0.0.1"];

    async fn wait_for_output(child: &mut Child) -> BufReader<tokio::process::ChildStdout> {
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(20), output.read_line(&mut line))
            .await
            .expect("the descendant did not start")
            .unwrap();
        output
    }

    async fn assert_end_of_file(mut output: BufReader<tokio::process::ChildStdout>) {
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), output.read_to_end(&mut rest))
            .await
            .expect("a process of the tree survived")
            .unwrap();
    }

    #[tokio::test]
    async fn normal_exit_leaves_an_empty_tree() {
        let (mut child, tree) = spawn_in_tree(&mut cmd(&["exit", "0"])).unwrap();
        assert!(child.wait().await.unwrap().success());
        terminate_child_tree(&tree, &mut child).await.unwrap();
        assert_eq!(tree.active_processes().unwrap(), 0);
    }

    #[tokio::test]
    async fn descendants_of_an_exited_shim_are_terminated() {
        let mut command = cmd(&["start", "", "/b"]);
        command.args(LONG_PING);
        let (mut child, tree) = spawn_in_tree(&mut command).unwrap();
        let output = wait_for_output(&mut child).await;
        assert!(child.wait().await.unwrap().success());
        assert!(tree.active_processes().unwrap() >= 1);
        terminate_child_tree(&tree, &mut child).await.unwrap();
        assert_eq!(tree.active_processes().unwrap(), 0);
        assert_end_of_file(output).await;
    }

    #[tokio::test]
    async fn a_multi_level_tree_is_terminated() {
        let mut command = cmd(&["cmd", "/d", "/c"]);
        command.args(LONG_PING);
        let (mut child, tree) = spawn_in_tree(&mut command).unwrap();
        let output = wait_for_output(&mut child).await;
        assert!(tree.active_processes().unwrap() >= 3);
        terminate_child_tree(&tree, &mut child).await.unwrap();
        assert_eq!(tree.active_processes().unwrap(), 0);
        assert_end_of_file(output).await;
    }

    #[tokio::test]
    async fn dropping_the_tree_kills_descendants_of_an_exited_shim() {
        let mut command = cmd(&["start", "", "/b"]);
        command.args(LONG_PING);
        let (mut child, tree) = spawn_in_tree(&mut command).unwrap();
        let output = wait_for_output(&mut child).await;
        child.wait().await.unwrap();
        drop(tree);
        assert_end_of_file(output).await;
    }

    #[tokio::test]
    async fn a_failed_job_assignment_never_runs_the_command() {
        let directory = tempfile::tempdir().unwrap();
        // A file handle is not a job, so the assignment fails.
        let not_a_job = std::fs::File::create(directory.path().join("not-a-job"))
            .unwrap()
            .into();
        let mut command = cmd(&["echo ran> ran.txt"]);
        command.current_dir(directory.path());
        assert!(spawn_into(&mut command, not_a_job).is_err());
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!directory.path().join("ran.txt").exists());
    }

    /// AUM itself may run inside a job (CI, IDE terminals, sandboxes). A second
    /// copy of this test binary joins one and uses a nested tree there.
    #[test]
    fn a_tree_nests_inside_an_outer_job() {
        const NAME: &str = "windows_job::tests::a_tree_nests_inside_an_outer_job";
        const MARKER: &str = "AUM_TEST_OUTER_JOB_MARKER";
        if let Some(marker) = std::env::var_os(MARKER) {
            let outer = kill_on_close_job().unwrap();
            // SAFETY: an owned job and the current-process pseudo handle.
            let joined = unsafe {
                AssignProcessToJobObject(
                    outer.as_raw_handle(),
                    windows_sys::Win32::System::Threading::GetCurrentProcess(),
                )
            };
            assert_ne!(joined, 0, "{}", io::Error::last_os_error());
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let mut command = cmd(&["cmd", "/d", "/c"]);
                    command.args(LONG_PING);
                    let (mut child, tree) = spawn_in_tree(&mut command).unwrap();
                    let output = wait_for_output(&mut child).await;
                    terminate_child_tree(&tree, &mut child).await.unwrap();
                    assert_end_of_file(output).await;
                });
            std::fs::write(marker, "done").unwrap();
            // Closing the outer job would kill this process before it exits.
            std::mem::forget(outer);
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("done");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([NAME, "--exact", "--test-threads=1"])
            .env(MARKER, &marker)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(marker.exists(), "the nested copy did not run the test");
    }
}
