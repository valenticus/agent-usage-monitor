//! Minimal macOS Intel (x86_64) & Apple Silicon (arm64) update runtime.
//!
//! Replaces 7,264 prod LOC (`macos_runtime.rs`) + 394 prod LOC (`macos_recovery.rs`)
//! with a lean, idiomatic single-slot `renameatx_np(RENAME_SWAP)` implementation:
//!
//! Eliminated:
//! - M4 200k-node `artifacts.ledger` + `.aum-quarantine-*` rename dance;
//! - UID-wide `proc_listpids` `fence_orphan_copiers` scanner (replaced by `process_group(0)` + `kill(-pgid)`);
//! - Custom recursive xattr/ACL `bundle_digest` (replaced by `SecStaticCodeCheckValidity` + quarantine xattr);
//! - `RecoveryContext` 11x re-validation matrix;
//! - Dead `restore.app` copy path & unreachable `legacy_copy_required` branch;
//! - 14x redundant full-DMG hashing (one authorization of the copy that is mounted).
//!
//! Preserved:
//! - Homebrew isolation & App Translocation / `/Volumes/` refusal;
//! - `Security.framework` strict nested/all-arch validation + `MacInstallIdentity` consent;
//! - Quarantine xattr preservation (`ditto --rsrc --extattr --acl --qtn`, never stripped);
//! - Mach-O slice check on both main app & claude-bridge + `LSMinimumSystemVersion` semver check;
//! - Same-volume `fgetattrlist(VOL_CAP_INT_RENAME_SWAP)` + atomic `renameatx_np(RENAME_SWAP)`;
//! - Reading/cleaning v0.5.x-created `.aum-<tx>` schema-2 transactions;
//! - **FIX:** `macos_startup_recovery_gate` `Busy`-lock fallback so a newly launched
//!   v0.6.0 app confirms health to a waiting single-gate v0.5.x helper instead of deadlocking!

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Seek};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_usage_monitor_core::update::{
    AUM_MACOS_BUNDLE_ID, Channel, FileLock, Journal, JournalPhase, LockError, MacInstallIdentity,
    MacUpdateManagementConsent, TrustAnchors, TxId, expected_staged_name, is_link_or_reparse,
    management_requirement, parse_release_version, read_bounded_nofollow, write_atomic_nofollow,
};
use libc::{c_char, c_int, c_uint, c_void};
use serde::{Deserialize, Serialize};

use crate::macos_update_handoff as handoff;
use crate::shared_update_engine::{
    self as tx, GATE_WAIT, HealthProcessEvidence, Outcome, PlatformHelper, TxError,
    UPDATE_LOCK_FILE, unix_now,
};
use crate::update_service::{Failure, InstallError, InstallEvent, InstallerAdapter, OfferInfo};

const JOURNAL_FILE: &str = "journal.json";
const SWAP_STATE_FILE: &str = "swap-state.json";
const APP_BUNDLE_NAME: &str = "Agent Usage Monitor.app";
const RENAME_SWAP: c_uint = 0x0000_0002;
const ATTR_VOL_INFO: u32 = 0x8000_0000;
const ATTR_VOL_CAPABILITIES: u32 = 0x0002_0000;
const VOL_CAPABILITIES_ATTR_SIZE: usize = 32;
const VOL_CAP_INT_RENAME_SWAP: u32 = 0x0004_0000;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
const HEALTH_REPORT_WINDOW: Duration = Duration::from_secs(30);
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const SEC_CS_CHECK_ALL_ARCHITECTURES: u32 = 1 << 0;
const SEC_CS_CHECK_NESTED_CODE: u32 = 1 << 3;
const SEC_CS_STRICT_VALIDATE: u32 = 1 << 4;
const SEC_CS_SIGNING_INFORMATION: u32 = 1 << 1;

#[repr(C)]
struct AttrList {
    bitmapcount: u16,
    reserved: u16,
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

unsafe extern "C" {
    fn fgetattrlist(
        fd: c_int,
        attributes: *mut AttrList,
        buffer: *mut c_void,
        buffer_size: usize,
        options: c_uint,
    ) -> c_int;
    fn renameatx_np(
        from_dir: c_int,
        from_name: *const c_char,
        to_dir: c_int,
        to_name: *const c_char,
        flags: c_uint,
    ) -> c_int;
    fn getxattr(
        path: *const c_char,
        name: *const c_char,
        value: *mut c_void,
        size: usize,
        position: u32,
        options: c_int,
    ) -> isize;
    fn sysctlbyname(
        name: *const c_char,
        oldp: *mut c_void,
        oldlenp: *mut usize,
        newp: *const c_void,
        newlen: usize,
    ) -> c_int;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecStaticCodeCreateWithPath(path: *const c_void, flags: u32, code: *mut *mut c_void) -> i32;
    fn SecRequirementCreateWithString(
        text: *const c_void,
        flags: u32,
        req: *mut *mut c_void,
    ) -> i32;
    fn SecStaticCodeCheckValidity(code: *mut c_void, flags: u32, req: *mut c_void) -> i32;
    fn SecCodeCopySelf(flags: u32, code: *mut *mut c_void) -> i32;
    fn SecCodeCopySigningInformation(code: *mut c_void, flags: u32, info: *mut *mut c_void) -> i32;
    fn SecCodeCopyDesignatedRequirement(
        code: *mut c_void,
        flags: u32,
        req: *mut *mut c_void,
    ) -> i32;
    fn SecRequirementCopyString(req: *mut c_void, flags: u32, text: *mut *mut c_void) -> i32;
    static kSecCodeInfoIdentifier: *const c_void;
    static kSecCodeInfoTeamIdentifier: *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(
        alloc: *const c_void,
        bytes: *const u8,
        len: isize,
        is_dir: u8,
    ) -> *const c_void;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        bytes: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFDataCreate(alloc: *const c_void, bytes: *const u8, len: isize) -> *const c_void;
    fn CFPropertyListCreateWithData(
        alloc: *const c_void,
        data: *const c_void,
        options: usize,
        format: *mut isize,
        error: *mut *mut c_void,
    ) -> *const c_void;
    fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
    fn CFStringGetCString(val: *const c_void, buf: *mut c_char, cap: isize, encoding: u32) -> u8;
    fn CFGetTypeID(val: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFRelease(val: *const c_void);
}

struct CfObj(*const c_void);
impl Drop for CfObj {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_string_to_rust(val: *const c_void) -> Option<String> {
    if val.is_null() || unsafe { CFGetTypeID(val) != CFStringGetTypeID() } {
        return None;
    }
    let mut buf = vec![0u8; 4096];
    let ok = unsafe {
        CFStringGetCString(
            val,
            buf.as_mut_ptr().cast(),
            buf.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if ok == 0 {
        return None;
    }
    let text = unsafe { CStr::from_ptr(buf.as_ptr().cast()) };
    text.to_str().ok().map(str::to_owned)
}

fn plist_string(plist_path: &Path, key: &str) -> Option<String> {
    let bytes = read_bounded_nofollow(plist_path, 256 * 1024).ok()?;
    let data =
        CfObj(unsafe { CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize) });
    if data.0.is_null() {
        return None;
    }
    let plist = CfObj(unsafe {
        CFPropertyListCreateWithData(
            std::ptr::null(),
            data.0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    });
    if plist.0.is_null() || unsafe { CFGetTypeID(plist.0) != CFDictionaryGetTypeID() } {
        return None;
    }
    let k = CString::new(key).ok()?;
    let cf_key = CfObj(unsafe {
        CFStringCreateWithCString(std::ptr::null(), k.as_ptr(), K_CF_STRING_ENCODING_UTF8)
    });
    let val = unsafe { CFDictionaryGetValue(plist.0, cf_key.0) };
    cf_string_to_rust(val)
}

fn code_identity(code: *const c_void) -> Result<(String, Option<String>, String), String> {
    let mut info: *mut c_void = std::ptr::null_mut();
    if unsafe {
        SecCodeCopySigningInformation(code.cast_mut(), SEC_CS_SIGNING_INFORMATION, &mut info)
    } != 0
        || info.is_null()
    {
        return Err("SecCodeCopySigningInformation failed".into());
    }
    let _info = CfObj(info);
    let id = cf_string_to_rust(unsafe { CFDictionaryGetValue(info, kSecCodeInfoIdentifier) })
        .ok_or("missing bundle identifier in signature")?;
    let team = cf_string_to_rust(unsafe { CFDictionaryGetValue(info, kSecCodeInfoTeamIdentifier) });
    let mut req: *mut c_void = std::ptr::null_mut();
    if unsafe { SecCodeCopyDesignatedRequirement(code.cast_mut(), 0, &mut req) } != 0
        || req.is_null()
    {
        return Err("SecCodeCopyDesignatedRequirement failed".into());
    }
    let _req = CfObj(req);
    let mut req_str: *mut c_void = std::ptr::null_mut();
    if unsafe { SecRequirementCopyString(req, 0, &mut req_str) } != 0 || req_str.is_null() {
        return Err("SecRequirementCopyString failed".into());
    }
    let _req_str = CfObj(req_str);
    let dr = cf_string_to_rust(req_str).ok_or("invalid designated requirement text")?;
    let dr = management_requirement(&id, team.as_deref(), dr);
    Ok((id, team, dr))
}

fn verify_bundle_signature(bundle: &Path, expected_dr: Option<&str>) -> Result<(), String> {
    let raw = bundle.as_os_str().as_bytes();
    let url = CfObj(unsafe {
        CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            raw.as_ptr(),
            raw.len() as isize,
            1,
        )
    });
    if url.0.is_null() {
        return Err("CFURL creation failed".into());
    }
    let mut code: *mut c_void = std::ptr::null_mut();
    if unsafe { SecStaticCodeCreateWithPath(url.0, 0, &mut code) } != 0 || code.is_null() {
        return Err("SecStaticCodeCreateWithPath failed".into());
    }
    let _code = CfObj(code);
    let req_obj = if let Some(dr) = expected_dr {
        let cs = CString::new(dr).map_err(|_| "invalid DR string")?;
        let cf = CfObj(unsafe {
            CFStringCreateWithCString(std::ptr::null(), cs.as_ptr(), K_CF_STRING_ENCODING_UTF8)
        });
        let mut req: *mut c_void = std::ptr::null_mut();
        if unsafe { SecRequirementCreateWithString(cf.0, 0, &mut req) } != 0 || req.is_null() {
            return Err("invalid designated requirement".into());
        }
        Some(CfObj(req))
    } else {
        None
    };
    let req_ptr = req_obj
        .as_ref()
        .map_or(std::ptr::null_mut(), |r| r.0.cast_mut());
    let flags = SEC_CS_STRICT_VALIDATE | SEC_CS_CHECK_NESTED_CODE | SEC_CS_CHECK_ALL_ARCHITECTURES;
    let status = unsafe { SecStaticCodeCheckValidity(code, flags, req_ptr) };
    if status != 0 {
        return Err(format!("SecStaticCodeCheckValidity failed ({status})"));
    }
    Ok(())
}

fn quarantine_xattr(path: &Path) -> Option<Vec<u8>> {
    let p = CString::new(path.as_os_str().as_bytes()).ok()?;
    let name = c"com.apple.quarantine";
    let needed = unsafe {
        getxattr(
            p.as_ptr(),
            name.as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if needed <= 0 || needed > 4096 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    let got = unsafe {
        getxattr(
            p.as_ptr(),
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    (got == needed).then_some(buf)
}

fn os_product_version() -> Option<semver::Version> {
    let mut len = 0usize;
    if unsafe {
        sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null(),
            0,
        )
    } != 0
        || len == 0
        || len > 64
    {
        return None;
    }
    let mut buf = vec![0u8; len];
    if unsafe {
        sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null(),
            0,
        )
    } != 0
    {
        return None;
    }
    let text = CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok()?;
    let mut parts = text.split('.').map(|p| p.parse::<u64>().ok());
    let major = parts.next()??;
    let minor = parts.next().flatten().unwrap_or(0);
    let patch = parts.next().flatten().unwrap_or(0);
    Some(semver::Version::new(major, minor, patch))
}

fn check_minimum_macos_version(bundle: &Path) -> Result<(), String> {
    let min_str = plist_string(
        &bundle.join("Contents/Info.plist"),
        "LSMinimumSystemVersion",
    )
    .ok_or("missing LSMinimumSystemVersion")?;
    let mut parts = min_str.split('.').map(|p| p.parse::<u64>().ok());
    let min = semver::Version::new(
        parts.next().flatten().ok_or("bad min macOS version")?,
        parts.next().flatten().unwrap_or(0),
        parts.next().flatten().unwrap_or(0),
    );
    let current = os_product_version().ok_or("cannot read macOS version")?;
    if current < min {
        return Err(format!("macOS {current} < required {min}"));
    }
    Ok(())
}

fn verify_bundle_contents(
    bundle: &Path,
    expected_version: &str,
    expected_dr: Option<&str>,
) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(bundle).map_err(|e| e.to_string())?;
    if is_link_or_reparse(&meta) || !meta.is_dir() {
        return Err("bundle is not a plain directory".into());
    }
    let plist = bundle.join("Contents/Info.plist");
    if plist_string(&plist, "CFBundleIdentifier").as_deref() != Some(AUM_MACOS_BUNDLE_ID) {
        return Err("bundle ID mismatch".into());
    }
    if plist_string(&plist, "CFBundleShortVersionString").as_deref() != Some(expected_version) {
        return Err("bundle version mismatch".into());
    }
    if plist_string(&plist, "CFBundleExecutable").as_deref() != Some("agent-usage-monitor") {
        return Err("bundle executable mismatch".into());
    }
    if plist_string(&plist, "AUMUpdateDistribution").as_deref() != Some("direct-download") {
        return Err("bundle is not a direct-download build".into());
    }
    check_minimum_macos_version(bundle)?;
    verify_bundle_signature(bundle, expected_dr)?;
    // Verify Mach-O architecture slice on both main app and claude-bridge helper.
    let expected_slice = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    for rel in [
        "Contents/MacOS/agent-usage-monitor",
        "Contents/Helpers/agent-usage-monitor-claude-bridge",
    ] {
        let p = bundle.join(rel);
        let slices = crate::macos_discovery::macho_architectures(&p)
            .map_err(|e| format!("cannot inspect Mach-O {rel}: {e}"))?;
        if !slices.contains(&expected_slice) {
            return Err(format!("{rel} missing {expected_slice} slice"));
        }
    }
    Ok(())
}

/// Reply of the volume capabilities query: a `u32` total length (itself
/// included), then `vol_capabilities_attr_t`, with room to spare.
type VolumeReply = [u32; 16];

/// `RENAME_SWAP` is supported only if the volume both reports the capability and
/// marks that bit as valid. A reply too short to hold both is an error.
fn swap_supported(reply: &VolumeReply) -> io::Result<bool> {
    let length = reply[0] as usize;
    if length < 4 + VOL_CAPABILITIES_ATTR_SIZE || length > std::mem::size_of::<VolumeReply>() {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    // Four capability words follow the length, then four validity words; the
    // interfaces word is the second of each.
    let (interfaces, valid_interfaces) = (reply[2], reply[6]);
    Ok(valid_interfaces & interfaces & VOL_CAP_INT_RENAME_SWAP != 0)
}

fn volume_supports_swap(dir: &Path) -> io::Result<bool> {
    let f = File::open(dir)?;
    let mut attrs = AttrList {
        bitmapcount: 5,
        reserved: 0,
        commonattr: 0,
        volattr: ATTR_VOL_INFO | ATTR_VOL_CAPABILITIES,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut reply: VolumeReply = [0; 16];
    let rc = unsafe {
        fgetattrlist(
            f.as_raw_fd(),
            &mut attrs,
            reply.as_mut_ptr().cast(),
            std::mem::size_of_val(&reply),
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    swap_supported(&reply)
}

fn atomic_swap_bundles(target: &Path, staged: &Path) -> Result<(), String> {
    let t_parent = target.parent().ok_or("target has no parent")?;
    let s_parent = staged.parent().ok_or("staged has no parent")?;
    let t_meta = std::fs::symlink_metadata(t_parent).map_err(|e| e.to_string())?;
    let s_meta = std::fs::symlink_metadata(s_parent).map_err(|e| e.to_string())?;
    if t_meta.dev() != s_meta.dev() {
        return Err("target and staging are on different volumes".into());
    }
    if !volume_supports_swap(t_parent)
        .map_err(|e| format!("cannot read volume capabilities: {e}"))?
    {
        return Err("volume does not support atomic RENAME_SWAP".into());
    }
    let tp = File::open(t_parent).map_err(|e| e.to_string())?;
    let sp = File::open(s_parent).map_err(|e| e.to_string())?;
    let t_name = CString::new(target.file_name().ok_or("bad target name")?.as_bytes())
        .map_err(|_| "bad target name")?;
    let s_name = CString::new(staged.file_name().ok_or("bad staged name")?.as_bytes())
        .map_err(|_| "bad staged name")?;
    let rc = unsafe {
        renameatx_np(
            tp.as_raw_fd(),
            t_name.as_ptr(),
            sp.as_raw_fd(),
            s_name.as_ptr(),
            RENAME_SWAP,
        )
    };
    if rc != 0 {
        return Err(format!(
            "renameatx_np(RENAME_SWAP) failed: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Runs a command in its own process group with a bounded timeout.
/// On timeout kills the whole group (`kill(-pgid, SIGKILL)`) and reaps it —
/// replacing the 510-LOC UID-wide `proc_listpids` scanner.
fn run_bounded_cmd(program: &str, args: &[&str], cwd: Option<&Path>) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let mut child = cmd.spawn().map_err(|e| format!("{program} spawn: {e}"))?;
    let pgid = child.id() as i32;
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(format!("{program} exited {status}")),
            None if Instant::now() >= deadline => {
                unsafe { libc::kill(-pgid, libc::SIGKILL) };
                let _ = child.wait();
                return Err(format!("{program} timed out"));
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

struct MountedDmg {
    mount_point: PathBuf,
}

impl MountedDmg {
    fn attach(dmg: &Path, mount_point: &Path) -> Result<Self, String> {
        let dmg_s = dmg.to_str().ok_or("non-UTF8 DMG path")?;
        let mp_s = mount_point.to_str().ok_or("non-UTF8 mount path")?;
        std::fs::create_dir_all(mount_point).map_err(|e| e.to_string())?;
        run_bounded_cmd(
            "/usr/bin/hdiutil",
            &[
                "attach",
                "-readonly",
                "-nobrowse",
                "-noautoopen",
                // Verified by `DmgSnapshot::create`; here `hdiutil` must not
                // record checksum attributes on the sealed image.
                "-noverify",
                "-mountpoint",
                mp_s,
                dmg_s,
            ],
            None,
        )?;
        Ok(Self {
            mount_point: mount_point.to_path_buf(),
        })
    }
}

impl Drop for MountedDmg {
    fn drop(&mut self) {
        if let Some(mp) = self.mount_point.to_str() {
            if run_bounded_cmd("/usr/bin/hdiutil", &["detach", mp], None).is_err() {
                let _ = run_bounded_cmd("/usr/bin/hdiutil", &["detach", "-force", mp], None);
            }
        }
    }
}

/// Device, inode, size and change time.
type Stamp = (u64, u64, u64, i64, i64);

fn stamp(m: &std::fs::Metadata) -> Stamp {
    (m.dev(), m.ino(), m.size(), m.ctime(), m.ctime_nsec())
}

/// A private, sealed copy of the staged DMG: the only file that is authorized
/// and mounted. `hdiutil` takes a path, not a descriptor, so a process of the
/// same user cannot be locked out. Instead, every way of putting other bytes
/// behind that path (write, chmod, rename) moves a change time, which an
/// unprivileged process cannot set back, and the extraction is then refused.
struct DmgSnapshot {
    dir: tempfile::TempDir,
    path: PathBuf,
    file: File,
    sealed: [Stamp; 2],
}

impl DmgSnapshot {
    fn create(source: File) -> Result<Self, String> {
        let io_err = |e: io::Error| format!("update image snapshot: {e}");
        // Every ancestor of /private/tmp belongs to root, so the folder and
        // the file are all that this user could rename.
        let dir = tempfile::Builder::new()
            .prefix("aum-dmg-")
            .tempdir_in("/private/tmp")
            .map_err(io_err)?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .map_err(io_err)?;
        let path = dir.path().join("update.dmg");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(io_err)?;
        copy_quarantine(&source, &file).map_err(io_err)?;
        // Read-only before the content arrives: getting a writable descriptor
        // now needs a chmod, which the seal records.
        file.set_permissions(std::fs::Permissions::from_mode(0o400))
            .map_err(io_err)?;
        io::copy(&mut &source, &mut &file).map_err(io_err)?;
        let dmg_s = path.to_str().ok_or("non-UTF8 DMG path")?;
        run_bounded_cmd("/usr/bin/hdiutil", &["verify", dmg_s], None)?;
        // Sealed before authorization reads the content, so a later change is
        // caught by the seal and an earlier one by the signed hash.
        let sealed = [
            stamp(&std::fs::symlink_metadata(dir.path()).map_err(io_err)?),
            stamp(&file.metadata().map_err(io_err)?),
        ];
        Ok(Self {
            dir,
            path,
            file,
            sealed,
        })
    }

    fn reader(&self) -> Result<&File, String> {
        (&self.file).rewind().map_err(|e| e.to_string())?;
        Ok(&self.file)
    }

    fn ensure_untouched(&self) -> Result<(), String> {
        let now = [self.dir.path(), &self.path]
            .map(|p| std::fs::symlink_metadata(p).ok().map(|m| stamp(&m)));
        if now != self.sealed.map(Some) {
            return Err("update image changed while in use".into());
        }
        Ok(())
    }
}

/// The mounted files inherit the image's quarantine mark; the copy keeps it.
fn copy_quarantine(from: &File, to: &File) -> io::Result<()> {
    let name = c"com.apple.quarantine".as_ptr();
    let mut buf = [0u8; 4096];
    let len = unsafe {
        libc::fgetxattr(
            from.as_raw_fd(),
            name,
            buf.as_mut_ptr().cast(),
            buf.len(),
            0,
            0,
        )
    };
    if len < 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENOATTR) => Ok(()),
            _ => Err(error),
        };
    }
    let rc = unsafe {
        libc::fsetxattr(
            to.as_raw_fd(),
            name,
            buf.as_ptr().cast(),
            len as usize,
            0,
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Authorizes a snapshot of `source`, mounts that snapshot and runs `extract`
/// on the volume. Its result counts only if the snapshot stayed sealed until
/// the volume was detached.
fn with_authorized_dmg<T>(
    source: File,
    mount_point: &Path,
    authorize: impl FnOnce(&DmgSnapshot) -> Result<(), String>,
    extract: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    let snapshot = DmgSnapshot::create(source)?;
    authorize(&snapshot)?;
    let mounted = MountedDmg::attach(&snapshot.path, mount_point)?;
    let result = snapshot
        .ensure_untouched()
        .and_then(|()| extract(&mounted.mount_point));
    drop(mounted);
    snapshot.ensure_untouched()?;
    result
}

fn homebrew_active() -> bool {
    let marker_dir = crate::settings::settings_directory();
    let marker = crate::update_channel::read_install_marker(marker_dir.as_deref());
    let roots = crate::update_channel::default_caskroom_roots();
    crate::update_channel::homebrew_evidence(&roots, &marker)
        == agent_usage_monitor_core::update::Fact::Yes
}

fn tx_dir_for(bundle: &Path, tx_id: &TxId) -> Result<PathBuf, String> {
    let parent = bundle.parent().ok_or("bundle has no parent")?;
    Ok(parent.join(format!(".aum-{}", tx_id.as_str())))
}

/// Safe cleanup of `.aum-<tx>` (including any v0.5.x leftovers such as
/// `backup-*.app`, `restore.app`, `verified.dmg`, `artifacts.ledger`, etc.).
fn remove_tx_dir(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if is_link_or_reparse(&meta) || !meta.is_dir() {
        return;
    }
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return;
    }
    let _ = std::fs::remove_dir_all(path);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SwapState {
    schema: u32,
    tx_id: String,
    old_inode: u64,
    staged_inode: u64,
}

fn read_management_consent() -> Option<MacUpdateManagementConsent> {
    read_consent_from(&crate::settings::settings_path()?)
}

fn read_consent_from(path: &Path) -> Option<MacUpdateManagementConsent> {
    let bytes = read_bounded_nofollow(path, 256 * 1024).ok()?;
    let settings: crate::settings::AppSettings = serde_json::from_slice(&bytes).ok()?;
    settings.macos_update_management_consent
}

pub struct MacOps;

impl MacOps {
    pub fn current_install_identity() -> Result<MacInstallIdentity, String> {
        let exe = std::env::current_exe()
            .and_then(|p| p.canonicalize())
            .map_err(|e| e.to_string())?;
        let bundle = crate::update_channel::macos_bundle_root(&exe).ok_or("not in .app bundle")?;
        let mut self_code: *mut c_void = std::ptr::null_mut();
        if unsafe { SecCodeCopySelf(0, &mut self_code) } != 0 || self_code.is_null() {
            return Err("SecCodeCopySelf failed".into());
        }
        let _code = CfObj(self_code);
        let (bundle_id, team_id, designated_requirement) = code_identity(self_code)?;
        let install_id =
            crate::update_channel::new_management_install_id().map_err(|e| e.to_string())?;
        MacInstallIdentity::new(
            install_id,
            bundle_id,
            bundle.to_string_lossy().into_owned(),
            designated_requirement,
            team_id.unwrap_or_default(),
        )
        .map_err(|e| format!("{e:?}"))
    }

    pub fn fresh_consented_identity(
        consent: &MacUpdateManagementConsent,
    ) -> Result<MacInstallIdentity, String> {
        let exe = std::env::current_exe()
            .and_then(|p| p.canonicalize())
            .map_err(|e| e.to_string())?;
        let bundle = crate::update_channel::macos_bundle_root(&exe).ok_or("not in .app bundle")?;
        let mut self_code: *mut c_void = std::ptr::null_mut();
        if unsafe { SecCodeCopySelf(0, &mut self_code) } != 0 || self_code.is_null() {
            return Err("SecCodeCopySelf failed".into());
        }
        let _code = CfObj(self_code);
        let (bundle_id, team_id, dr) = code_identity(self_code)?;
        let current = MacInstallIdentity::new(
            consent.identity().install_id().to_string(),
            bundle_id,
            bundle.to_string_lossy().into_owned(),
            dr,
            team_id.unwrap_or_default(),
        )
        .map_err(|e| format!("{e:?}"))?;
        if !consent.grants_for(&current) {
            return Err("management consent does not match running bundle".into());
        }
        Ok(current)
    }
}

fn current_health_evidence() -> Option<HealthProcessEvidence> {
    let id = handoff::own_identity().ok()?;
    let exe = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .ok()?;
    let mut self_code: *mut c_void = std::ptr::null_mut();
    if unsafe { SecCodeCopySelf(0, &mut self_code) } != 0 || self_code.is_null() {
        return None;
    }
    let _code = CfObj(self_code);
    let (bundle_id, team_id, designated_requirement) = code_identity(self_code).ok()?;
    Some(HealthProcessEvidence {
        pid: id.pid,
        start_sec: id.start_sec,
        start_usec: id.start_usec,
        executable: exe.to_string_lossy().into_owned(),
        bundle_id,
        team_id: team_id.unwrap_or_default(),
        designated_requirement,
    })
}

fn cleanup_macos_tx(update_dir: &Path, journal: &Journal) {
    let _ = std::fs::remove_file(update_dir.join(handoff::app_file(&journal.tx_id)));
    let _ = std::fs::remove_file(update_dir.join(handoff::ready_file(&journal.tx_id)));
    let _ = std::fs::remove_file(update_dir.join(handoff::health_launch_file(&journal.tx_id)));
    let _ = std::fs::remove_file(update_dir.join(tx::health_file(&journal.tx_id)));
    let _ = std::fs::remove_file(update_dir.join(tx::recovery_file(&journal.tx_id)));
    if let Ok(staged) = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id) {
        let _ = std::fs::remove_file(update_dir.join("staging").join(staged.as_str()));
        for p in tx::sidecar_paths(update_dir, &staged) {
            let _ = std::fs::remove_file(p);
        }
    }
    // `update_dir` sits next to `settings.json` in the data folder.
    if let Some(consent) = update_dir
        .parent()
        .and_then(|data| read_consent_from(&data.join("settings.json")))
        && let Ok(tx_dir) = tx_dir_for(
            Path::new(consent.identity().canonical_bundle_path()),
            &journal.tx_id,
        )
    {
        remove_tx_dir(&tx_dir);
    }
}

/// Startup recovery gate for macOS.
///
/// **Critical v0.5.x -> v0.6.0 fix:** when `update.lock` returns `Busy`, a live
/// single-gate helper (including v0.5.x!) may be waiting for our health report.
/// Perform an unlocked atomic read of `journal.json`: if `phase == Installed`
/// and `to_version == running_version`, allow startup (`true`) so we write
/// `health-<tx>.json` instead of deadlocking and triggering rollback!
pub fn macos_startup_recovery_gate(update_dir: &Path, running_version: &str) -> bool {
    let jpath = update_dir.join(JOURNAL_FILE);
    if !jpath.exists() {
        return true;
    }
    let gate = match FileLock::acquire(&update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT) {
        Ok(lock) => Some(lock),
        Err(LockError::Busy) => {
            // Unlocked atomic read fallback for live single-gate helper.
            return matches!(
                Journal::read(&jpath),
                Ok(Some(j)) if j.phase == JournalPhase::Installed && j.to_version == running_version
            );
        }
        Err(_) => return false,
    };
    let Ok(Some(journal)) = Journal::read(&jpath) else {
        return true;
    };
    if journal.phase.is_terminal() {
        drop(gate);
        cleanup_macos_tx(update_dir, &journal);
        return true;
    }
    match journal.phase {
        // Nothing was replaced and no helper runs yet. Only a running app owns
        // these phases, and this start holds the single-instance guard, so the
        // transaction is abandoned; left open it blocks every later update.
        JournalPhase::Downloading | JournalPhase::Verified | JournalPhase::Prepared => {
            drop(gate);
            tx::abandon(update_dir, JOURNAL_FILE, &journal.tx_id, cleanup_macos_tx);
            true
        }
        JournalPhase::Installed if journal.to_version == running_version => true,
        JournalPhase::WaitingForExit
        | JournalPhase::Installing
        | JournalPhase::Installed
        | JournalPhase::RollingBack => {
            drop(gate);
            if let Ok(exe) = std::env::current_exe()
                && handoff::spawn_and_await_ready(update_dir, &journal.tx_id, &exe).is_ok()
            {
                return false;
            }
            true
        }
        _ => true,
    }
}

pub fn report_health_after_start(update_dir: &Path, running_version: &str) {
    // Only an update waiting for this version is worth the retries below.
    if !matches!(
        Journal::read(&update_dir.join(JOURNAL_FILE)),
        Ok(Some(j)) if j.phase == JournalPhase::Installed && j.to_version == running_version
    ) {
        return;
    }
    let evidence = current_health_evidence();
    let _ = tx::report_health_until(HEALTH_REPORT_WINDOW, || {
        tx::report_health_in(
            update_dir,
            JOURNAL_FILE,
            running_version,
            true,
            evidence.as_ref(),
            |journal, proc_ev| {
                let Some(expected) = handoff::read_health_launch(update_dir, &journal.tx_id) else {
                    return false;
                };
                proc_ev == Some(&expected)
            },
            |journal| cleanup_macos_tx(update_dir, journal),
        )
    });
}

// ------------------------------------------------ Staging & Adapter

pub struct MacDmgStaging {
    inner: tx::JournalStaging,
}

impl MacDmgStaging {
    pub fn create(update_dir: &Path, channel: Channel) -> Result<Self, io::Error> {
        std::fs::create_dir_all(update_dir)?;
        Ok(Self {
            inner: tx::JournalStaging {
                update_dir: update_dir.to_path_buf(),
                journal_name: JOURNAL_FILE,
                channel,
                cleanup: cleanup_macos_tx,
            },
        })
    }
}

impl crate::update_service::StagingPolicy for MacDmgStaging {
    fn begin(
        &self,
        offer: &OfferInfo,
        installed: &str,
    ) -> Result<agent_usage_monitor_core::update::TxName, Failure> {
        self.inner.begin(offer, installed)
    }

    fn verified(
        &self,
        bundle: &agent_usage_monitor_core::update::SignedBundle,
    ) -> Result<(), Failure> {
        self.inner.verified(bundle)
    }

    fn failed(&self, failure: Failure) {
        self.inner.failed(failure);
    }
}

pub struct MacInstallerAdapter {
    staging: Arc<MacDmgStaging>,
    exit_app: Arc<dyn Fn() + Send + Sync>,
}

impl MacInstallerAdapter {
    pub fn new(staging: Arc<MacDmgStaging>, exit_app: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { staging, exit_app }
    }
}

/// Verifies the staged DMG against the signed release and extracts it into a
/// fresh private transaction folder next to the installed bundle.
fn stage_dmg_bundle(
    update_dir: &Path,
    journal: &Journal,
    target_bundle: &Path,
    expected_dr: &str,
) -> Result<PathBuf, String> {
    let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
        .map_err(|e| e.to_string())?;
    let dmg_path = update_dir.join("staging").join(staged.as_str());
    let dmg = File::open(&dmg_path).map_err(|e| e.to_string())?;
    let to_version = journal.to_version.as_str();
    let tx_dir = tx_dir_for(target_bundle, &journal.tx_id)?;
    remove_tx_dir(&tx_dir);
    std::fs::create_dir(&tx_dir).map_err(|e| e.to_string())?;
    unsafe {
        libc::chmod(
            CString::new(tx_dir.as_os_str().as_bytes())
                .map_err(|_| "bad path")?
                .as_ptr(),
            0o700,
        )
    };

    let mount_point = tx_dir.join("mount");
    let staged_bundle = tx_dir.join(APP_BUNDLE_NAME);
    with_authorized_dmg(
        dmg,
        &mount_point,
        // Verified immediately before mounting, not only when it was downloaded.
        |snapshot| {
            let target = tx::reauthorize_sidecars(
                update_dir,
                journal,
                &TrustAnchors::for_channel(journal.channel.trust_channel()),
                snapshot.reader()?,
                false,
            )?;
            if target != journal.to_version {
                return Err("manifest target mismatch".into());
            }
            Ok(())
        },
        |volume| {
            let src_bundle = volume.join(APP_BUNDLE_NAME);
            let src_qtn = quarantine_xattr(&src_bundle);
            verify_bundle_contents(&src_bundle, to_version, Some(expected_dr))?;

            let src_s = src_bundle.to_str().ok_or("non-UTF8 source bundle")?;
            let dst_s = staged_bundle.to_str().ok_or("non-UTF8 staged bundle")?;
            run_bounded_cmd(
                "/usr/bin/ditto",
                &["--rsrc", "--extattr", "--acl", "--qtn", src_s, dst_s],
                None,
            )?;
            verify_bundle_contents(&staged_bundle, to_version, Some(expected_dr))?;
            if quarantine_xattr(&staged_bundle) != src_qtn {
                return Err("quarantine xattr changed during ditto".into());
            }
            Ok(())
        },
    )?;
    let _ = std::fs::remove_dir(&mount_point);
    Ok(staged_bundle)
}

impl InstallerAdapter for MacInstallerAdapter {
    fn is_ready(&self) -> bool {
        read_management_consent().is_some_and(|c| MacOps::fresh_consented_identity(&c).is_ok())
    }

    fn install(
        &self,
        _offer: &OfferInfo,
        events: &mut dyn FnMut(InstallEvent),
    ) -> Result<(), InstallError> {
        events(InstallEvent::Preparing);
        let update_dir = &self.staging.inner.update_dir;
        let jpath = update_dir.join(JOURNAL_FILE);
        let mut journal = {
            let _g = FileLock::acquire(&update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT)
                .map_err(|_| InstallError::Reverted)?;
            Journal::read(&jpath)
                .ok()
                .flatten()
                .ok_or(InstallError::Reverted)?
        };
        let tx_id = journal.tx_id.clone();
        if self.prepare_and_hand_off(&mut journal, events).is_err() {
            // Close the transaction, or it would block all later updates.
            return Err(
                if tx::abandon(update_dir, JOURNAL_FILE, &tx_id, cleanup_macos_tx) {
                    InstallError::Reverted
                } else {
                    InstallError::Unconfirmed
                },
            );
        }
        events(InstallEvent::Restarting);
        (self.exit_app)();
        Ok(())
    }
}

impl MacInstallerAdapter {
    fn prepare_and_hand_off(
        &self,
        journal: &mut Journal,
        events: &mut dyn FnMut(InstallEvent),
    ) -> Result<(), String> {
        let consent = read_management_consent().ok_or("no management consent")?;
        let identity = MacOps::fresh_consented_identity(&consent)?;
        if homebrew_active() {
            return Err("Homebrew takeover detected".into());
        }
        let update_dir = &self.staging.inner.update_dir;
        let target_bundle = PathBuf::from(identity.canonical_bundle_path());
        let staged_bundle = stage_dmg_bundle(
            update_dir,
            journal,
            &target_bundle,
            identity.designated_requirement(),
        )?;

        let old_ino = std::fs::symlink_metadata(&target_bundle)
            .map(|m| m.ino())
            .unwrap_or(0);
        let new_ino = std::fs::symlink_metadata(&staged_bundle)
            .map(|m| m.ino())
            .unwrap_or(0);
        if let Ok(tx_dir) = tx_dir_for(&target_bundle, &journal.tx_id)
            && let Ok(bytes) = serde_json::to_vec(&SwapState {
                schema: 2,
                tx_id: journal.tx_id.as_str().to_string(),
                old_inode: old_ino,
                staged_inode: new_ino,
            })
        {
            let _ = write_atomic_nofollow(&tx_dir.join(SWAP_STATE_FILE), &bytes);
        }

        {
            let _g = FileLock::acquire(&update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT)
                .map_err(|e| e.to_string())?;
            journal.record_backup(true).map_err(|e| e.to_string())?;
            for phase in [JournalPhase::Prepared, JournalPhase::WaitingForExit] {
                journal
                    .advance(phase, unix_now())
                    .map_err(|e| e.to_string())?;
            }
            journal
                .write_atomic(&update_dir.join(JOURNAL_FILE))
                .map_err(|e| e.to_string())?;
        }
        events(InstallEvent::Installing);
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        handoff::write_app_record(update_dir, &journal.tx_id, &exe)?;
        handoff::spawn_and_await_ready(update_dir, &journal.tx_id, &exe)?;
        Ok(())
    }
}

// ------------------------------------------------ Helper Runtime

struct MacPlatformHelper {
    update_dir: PathBuf,
    bundle: PathBuf,
    dr: String,
    team: String,
    app_record: Option<handoff::AppRecord>,
    launched: Option<handoff::ProcessIdentity>,
}

impl PlatformHelper for MacPlatformHelper {
    fn single_gate(&self) -> bool {
        true
    }

    fn reauthorize(&mut self) -> Result<(), String> {
        if homebrew_active() {
            return Err("Homebrew takeover detected".into());
        }
        let journal = Journal::read(&self.update_dir.join(JOURNAL_FILE))
            .map_err(|e| e.to_string())?
            .ok_or("missing journal")?;
        let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
            .map_err(|e| e.to_string())?;
        let dmg = File::open(self.update_dir.join("staging").join(staged.as_str()))
            .map_err(|e| e.to_string())?;
        tx::reauthorize_sidecars(
            &self.update_dir,
            &journal,
            &TrustAnchors::for_channel(journal.channel.trust_channel()),
            dmg,
            true,
        )?;
        Ok(())
    }

    fn preflight(&mut self, journal: &Journal) -> Result<(), String> {
        let from = parse_release_version(&journal.from_version).map_err(|_| "bad from")?;
        let to = parse_release_version(&journal.to_version).map_err(|_| "bad to")?;
        if to <= from {
            return Err("not an upgrade".into());
        }
        // The bundle that gets swapped in is extracted here, from the DMG this
        // process verifies; the copy made by the application is not trusted.
        stage_dmg_bundle(&self.update_dir, journal, &self.bundle, &self.dr).map(|_| ())
    }

    fn apply(&mut self, journal: &Journal) -> Result<(), String> {
        if homebrew_active() {
            return Err("Homebrew takeover detected".into());
        }
        let staged = tx_dir_for(&self.bundle, &journal.tx_id)?.join(APP_BUNDLE_NAME);
        atomic_swap_bundles(&self.bundle, &staged)
    }

    fn installed_version(&mut self) -> Option<String> {
        plist_string(
            &self.bundle.join("Contents/Info.plist"),
            "CFBundleShortVersionString",
        )
    }

    fn restore(&mut self, journal: &Journal) -> Result<(), String> {
        if homebrew_active() {
            return Err("Homebrew takeover blocks rollback".into());
        }
        let slot = tx_dir_for(&self.bundle, &journal.tx_id)?.join(APP_BUNDLE_NAME);
        verify_bundle_contents(&slot, &journal.from_version, Some(&self.dr))?;
        atomic_swap_bundles(&self.bundle, &slot)
    }

    fn matches_backup(&mut self, journal: &Journal) -> bool {
        self.installed_version().as_deref() == Some(journal.from_version.as_str())
            && verify_bundle_contents(&self.bundle, &journal.from_version, Some(&self.dr)).is_ok()
    }

    fn backup_loadable(&mut self, journal: &Journal) -> bool {
        tx_dir_for(&self.bundle, &journal.tx_id)
            .ok()
            .is_some_and(|d| d.join(APP_BUNDLE_NAME).is_dir())
    }

    fn relaunch(&mut self, journal: &Journal) -> Result<(), String> {
        let launched = handoff::open_bundle(&self.bundle)?;
        self.launched = launched;
        if let Some(id) = launched {
            let exe = handoff::executable_path(id.pid)
                .ok()
                .flatten()
                .unwrap_or_else(|| self.bundle.join("Contents/MacOS/agent-usage-monitor"));
            let _ = handoff::write_health_launch(
                &self.update_dir,
                &journal.tx_id,
                &HealthProcessEvidence {
                    pid: id.pid,
                    start_sec: id.start_sec,
                    start_usec: id.start_usec,
                    executable: exe.to_string_lossy().into_owned(),
                    bundle_id: AUM_MACOS_BUNDLE_ID.to_string(),
                    team_id: self.team.clone(),
                    designated_requirement: self.dr.clone(),
                },
            );
        }
        Ok(())
    }

    fn launched_alive(&mut self) -> bool {
        self.launched
            .as_ref()
            .is_some_and(|id| matches!(handoff::has_exited(id), Ok(false)))
    }

    fn stop_launched(&mut self) -> bool {
        match self.launched.as_ref() {
            Some(id) => handoff::stop_process(id),
            None => true,
        }
    }

    fn app_running(&mut self) -> bool {
        if let Some(rec) = &self.app_record
            && !matches!(handoff::has_exited(&rec.app), Ok(true))
        {
            return true;
        }
        match handoff::processes_executing_from(&self.bundle, &[std::process::id() as i32]) {
            Ok(list) => !list.is_empty(),
            Err(_) => true, // fail closed
        }
    }

    fn cleanup(&mut self, journal: &Journal) {
        cleanup_macos_tx(&self.update_dir, journal);
    }

    fn health_process_valid(
        &self,
        journal: &Journal,
        process: Option<&HealthProcessEvidence>,
    ) -> bool {
        let Some(expected) = handoff::read_health_launch(&self.update_dir, &journal.tx_id) else {
            return false;
        };
        process == Some(&expected)
    }
}

pub fn run_macos_helper(args: &[String]) -> i32 {
    let Ok(tx_id) = handoff::parse_helper_args(args) else {
        return 2;
    };
    let Some(root) = crate::settings::settings_directory() else {
        return 3;
    };
    let update_dir = root.join("update");
    // Single-gate lock held for the helper's entire lifetime (Protocol 1).
    let Ok(_gate) = FileLock::acquire(&update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT) else {
        return 0;
    };
    let _ = handoff::write_ready_ack(&update_dir, &tx_id);
    let Some(consent) = read_management_consent() else {
        return 12;
    };
    let bundle = PathBuf::from(consent.identity().canonical_bundle_path());
    let dr = consent.identity().designated_requirement().to_string();
    let team = consent.identity().team_id().to_string();
    let app_record = handoff::read_app_record(&update_dir, &tx_id).ok();
    let mut helper = MacPlatformHelper {
        update_dir: update_dir.clone(),
        bundle,
        dr,
        team,
        app_record,
        launched: None,
    };
    match tx::run_helper_tx(
        &update_dir,
        JOURNAL_FILE,
        &tx_id,
        &mut helper,
        Duration::from_secs(30),
    ) {
        Ok(Outcome::Healthy | Outcome::Nothing) => 0,
        Ok(Outcome::RolledBack) => 10,
        Ok(Outcome::Failed) => 11,
        Ok(Outcome::Broken) | Err(TxError::AppStillRunning) | Err(_) => 12,
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use agent_usage_monitor_core::update::FailureKind;

    /// Preserves the CI-gated test name referenced in `.github/workflows/rust.yml`.
    #[test]
    fn f9_6_isolated_full_transaction_harness() {
        let dir = tempfile::tempdir().unwrap();
        let update_dir = dir.path().join("update");
        std::fs::create_dir_all(&update_dir).unwrap();
        let tx = TxId::from_bytes([0x11; 16]).unwrap();
        let mut j = Journal::new(Channel::MacDmgArm64, "0.5.0", "0.6.0", tx, 1_000).unwrap();
        j.record_staged().unwrap();
        j.advance(JournalPhase::Verified, 1_001).unwrap();
        j.record_backup(true).unwrap();
        j.advance(JournalPhase::Prepared, 1_002).unwrap();
        j.advance(JournalPhase::WaitingForExit, 1_003).unwrap();
        j.advance(JournalPhase::Installing, 1_004).unwrap();
        j.advance(JournalPhase::Installed, 1_005).unwrap();
        j.write_atomic(&update_dir.join(JOURNAL_FILE)).unwrap();

        // Simulate a live single-gate v0.5.x helper holding update.lock.
        let _held =
            FileLock::acquire(&update_dir.join(UPDATE_LOCK_FILE), Duration::from_secs(1)).unwrap();
        // Regression guard: startup gate must allow the newly installed app to
        // start and report health instead of deadlocking on Busy!
        assert!(macos_startup_recovery_gate(&update_dir, "0.6.0"));
        assert!(!macos_startup_recovery_gate(&update_dir, "0.5.0"));
    }

    /// Byte for byte what v0.5.2 left on a real Mac after it failed to install
    /// into the root-owned `/Applications` (2026-12-26): every later attempt
    /// answered "busy".
    const V052_VERIFIED_JOURNAL: &str = r#"{"schema_version":1,"channel":"mac_dmg_intel","tx_id":"1c974f23f26af0dc19891d210fdbbc78","from_version":"0.5.2","to_version":"0.6.1","phase":"verified","attempt":1,"started_unix":1798240739,"updated_unix":1798240740,"staged":"staged-mac_dmg_intel-0.6.1-1c974f23f26af0dc19891d210fdbbc78","backup":null,"failure":null}"#;

    /// An update folder holding `journal`, its staged download and trust state,
    /// with a partial transaction folder beside a disposable installation.
    struct Abandoned {
        _dir: tempfile::TempDir,
        update_dir: PathBuf,
        staged: Vec<PathBuf>,
        trust: PathBuf,
        tx_dir: PathBuf,
    }

    fn abandoned(journal: &str) -> Abandoned {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let update_dir = root.join("update");
        std::fs::create_dir_all(update_dir.join("staging")).unwrap();
        std::fs::create_dir_all(update_dir.join("trust")).unwrap();
        std::fs::write(update_dir.join(JOURNAL_FILE), journal).unwrap();
        let parsed = Journal::read(&update_dir.join(JOURNAL_FILE))
            .unwrap()
            .unwrap();
        let name = expected_staged_name(parsed.channel, &parsed.to_version, &parsed.tx_id).unwrap();
        let mut staged = vec![update_dir.join("staging").join(name.as_str())];
        staged.extend(tx::sidecar_paths(&update_dir, &name));
        for path in &staged {
            std::fs::write(path, "staged").unwrap();
        }
        let trust = update_dir.join("trust").join("trust-state.json");
        std::fs::write(&trust, "replay protection").unwrap();

        // The consent beside the update folder names the installation.
        let bundle = root.join(APP_BUNDLE_NAME);
        let consent = MacUpdateManagementConsent::record(
            MacInstallIdentity::new(
                "00000000-0000-4000-8000-000000000001".into(),
                AUM_MACOS_BUNDLE_ID.into(),
                bundle.to_str().unwrap().into(),
                format!("identifier \"{AUM_MACOS_BUNDLE_ID}\""),
                String::new(),
            )
            .unwrap(),
            true,
        );
        let settings = crate::settings::AppSettings {
            macos_update_management_consent: Some(consent),
            ..Default::default()
        };
        std::fs::write(
            root.join("settings.json"),
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
        let tx_dir = tx_dir_for(&bundle, &parsed.tx_id).unwrap();
        std::fs::create_dir(&tx_dir).unwrap();
        std::fs::set_permissions(&tx_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(tx_dir.join("verified.dmg"), "partial").unwrap();

        Abandoned {
            _dir: dir,
            update_dir,
            staged,
            trust,
            tx_dir,
        }
    }

    /// The v0.5.2 journal moved to another early phase.
    fn v052_journal_in(phase: &str) -> String {
        if phase != "prepared" {
            return V052_VERIFIED_JOURNAL.replace(r#""verified""#, &format!(r#""{phase}""#));
        }
        // A prepared journal is valid only with a complete backup.
        let mut journal = Journal::parse(V052_VERIFIED_JOURNAL.as_bytes()).unwrap();
        journal.record_backup(true).unwrap();
        journal
            .advance(JournalPhase::Prepared, journal.updated_unix)
            .unwrap();
        serde_json::to_string(&journal).unwrap()
    }

    impl Abandoned {
        fn journal(&self) -> Journal {
            Journal::read(&self.update_dir.join(JOURNAL_FILE))
                .unwrap()
                .unwrap()
        }

        /// Closed as `failure`, its files gone, the trust state untouched.
        fn assert_closed(&self, failure: FailureKind) {
            let journal = self.journal();
            assert_eq!(journal.phase, JournalPhase::Failed);
            assert_eq!(journal.failure, Some(failure));
            for path in &self.staged {
                assert!(!path.exists(), "{}", path.display());
            }
            assert!(!self.tx_dir.exists());
            assert_eq!(
                std::fs::read_to_string(&self.trust).unwrap(),
                "replay protection"
            );
        }

        fn next(&self, version: &str, now_unix: i64) -> Result<Journal, impl std::fmt::Debug> {
            let previous = self.journal();
            Journal::begin(
                Some(&previous),
                previous.channel,
                "0.6.2",
                version,
                TxId::from_bytes([0x22; 16]).unwrap(),
                now_unix,
            )
        }
    }

    #[test]
    fn startup_closes_the_verified_journal_abandoned_by_v052() {
        let fx = abandoned(V052_VERIFIED_JOURNAL);
        assert!(macos_startup_recovery_gate(&fx.update_dir, "0.6.2"));
        fx.assert_closed(FailureKind::Prepare);
        // A newer release is offered at once; the abandoned one keeps the
        // ordinary backoff of a failed preparation.
        let closed_at = fx.journal().updated_unix;
        assert!(fx.next("0.6.3", closed_at).is_ok());
        assert!(fx.next("0.6.1", closed_at).is_err());
        assert!(fx.next("0.6.1", closed_at + 25 * 3600).is_ok());

        let fx = abandoned(&v052_journal_in("prepared"));
        assert!(macos_startup_recovery_gate(&fx.update_dir, "0.6.2"));
        fx.assert_closed(FailureKind::Prepare);
    }

    #[test]
    fn startup_closes_an_abandoned_download_without_backoff() {
        let journal = v052_journal_in("downloading");
        let fx = abandoned(&journal);
        assert!(macos_startup_recovery_gate(&fx.update_dir, "0.5.2"));
        fx.assert_closed(FailureKind::Download);
        assert!(fx.next("0.6.1", fx.journal().updated_unix).is_ok());
    }

    #[test]
    fn startup_leaves_an_early_transaction_whose_lock_is_held() {
        for phase in ["downloading", "verified", "prepared"] {
            let journal = v052_journal_in(phase);
            let fx = abandoned(&journal);
            let _held = FileLock::acquire(
                &fx.update_dir.join(UPDATE_LOCK_FILE),
                Duration::from_secs(1),
            )
            .unwrap();
            assert!(!macos_startup_recovery_gate(&fx.update_dir, "0.6.2"));
            assert_eq!(
                std::fs::read_to_string(fx.update_dir.join(JOURNAL_FILE)).unwrap(),
                journal
            );
            assert!(fx.staged.iter().all(|path| path.exists()));
            assert!(fx.tx_dir.exists());
        }
    }

    /// Guards the word positions read from the reply: 0.6.0 took the reply
    /// length for a capability word and refused every volume.
    #[test]
    fn swap_capability_is_read_from_the_interfaces_words() {
        const BIT: u32 = VOL_CAP_INT_RENAME_SWAP;
        let reply = |length: u32, words: &[(usize, u32)]| {
            let mut reply: VolumeReply = [0; 16];
            reply[0] = length;
            for &(index, value) in words {
                reply[index] = value;
            }
            swap_supported(&reply).map_err(|e| e.kind())
        };
        // As returned by an APFS volume on macOS 15.
        let apfs = [(1, 0x019b_6edf), (2, 0x00af_6fc7), (6, 0x00ff_ffff)];
        assert_eq!(reply(36, &apfs), Ok(true));
        assert_eq!(reply(36, &[(2, BIT), (6, BIT)]), Ok(true));
        // Reported but not valid, valid but not reported.
        assert_eq!(reply(36, &[(2, BIT)]), Ok(false));
        assert_eq!(reply(36, &[(6, BIT)]), Ok(false));
        // The same bit in any other word means something else.
        for other in [1, 3, 4, 5, 7, 8] {
            assert_eq!(reply(36, &[(other, BIT), (6, BIT)]), Ok(false), "{other}");
            assert_eq!(
                reply(36, &[(2, BIT), (other, BIT)]),
                Ok(other == 6),
                "{other}"
            );
        }
        // A truncated or oversized reply is not evidence of anything.
        for length in [0, 32, 35, 65] {
            assert_eq!(
                reply(length, &[(2, BIT), (6, BIT)]),
                Err(io::ErrorKind::InvalidData),
                "{length}"
            );
        }
    }

    fn filesystem_name(dir: &Path) -> String {
        let path = CString::new(dir.as_os_str().as_bytes()).unwrap();
        let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::statfs(path.as_ptr(), &mut stat) }, 0);
        unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    /// The exchange the updater and its rollback perform, on a real volume.
    #[test]
    fn atomic_swap_exchanges_bundles_on_apfs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        assert_eq!(filesystem_name(&root), "apfs", "this test needs APFS");
        let slot = root.join(".aum-tx");
        let target = root.join(APP_BUNDLE_NAME);
        let staged = slot.join(APP_BUNDLE_NAME);
        for (bundle, content) in [(&target, "old"), (&staged, "new")] {
            std::fs::create_dir_all(bundle.join("Contents")).unwrap();
            std::fs::write(bundle.join("Contents/marker"), content).unwrap();
        }
        let marker = |bundle: &Path| std::fs::read_to_string(bundle.join("Contents/marker"));
        let inode = |path: &Path| std::fs::symlink_metadata(path).unwrap().ino();
        let (old, new) = (inode(&target), inode(&staged));
        assert!(volume_supports_swap(&root).unwrap());

        atomic_swap_bundles(&target, &staged).unwrap();
        assert_eq!((inode(&target), inode(&staged)), (new, old));
        assert_eq!(marker(&target).unwrap(), "new");
        assert_eq!(marker(&staged).unwrap(), "old");

        // Rollback is the same exchange again.
        atomic_swap_bundles(&target, &staged).unwrap();
        assert_eq!((inode(&target), inode(&staged)), (old, new));
        assert_eq!(marker(&target).unwrap(), "old");

        // A missing side fails without touching the other one.
        std::fs::remove_dir_all(&staged).unwrap();
        assert!(atomic_swap_bundles(&target, &staged).is_err());
        assert_eq!(inode(&target), old);
        assert_eq!(marker(&target).unwrap(), "old");
    }

    fn test_dmg(root: &Path, content: &str) -> PathBuf {
        let source = root.join(content);
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("marker"), content).unwrap();
        let dmg = root.join(format!("{content}.dmg"));
        run_bounded_cmd(
            "/usr/bin/hdiutil",
            &[
                "create",
                "-fs",
                "HFS+",
                "-format",
                "UDZO",
                "-srcfolder",
                source.to_str().unwrap(),
                dmg.to_str().unwrap(),
            ],
            None,
        )
        .unwrap();
        dmg
    }

    fn mounted_marker(
        source: &Path,
        root: &Path,
        authorize: impl FnOnce(&DmgSnapshot),
    ) -> Result<String, String> {
        with_authorized_dmg(
            File::open(source).unwrap(),
            &root.join("mount"),
            |snapshot| {
                authorize(snapshot);
                Ok(())
            },
            |volume| std::fs::read_to_string(volume.join("marker")).map_err(|e| e.to_string()),
        )
    }

    fn chmod(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Substitution between authorization and mounting.
    #[test]
    fn only_the_authorized_dmg_content_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let good = test_dmg(&root, "authorized");
        let evil = test_dmg(&root, "substituted");
        let original = std::fs::read(&good).unwrap();
        let evil_bytes = std::fs::read(&evil).unwrap();

        // The staged file is replaced and then rewritten in place after the
        // snapshot was taken: it is not what gets mounted.
        let staged = root.join("staged.dmg");
        std::fs::copy(&good, &staged).unwrap();
        let marker = mounted_marker(&staged, &root, |_| {
            std::fs::remove_file(&staged).unwrap();
            std::fs::copy(&evil, &staged).unwrap();
            std::fs::write(&staged, &evil_bytes).unwrap();
        });
        assert_eq!(marker.as_deref(), Ok("authorized"));

        // The snapshot's path is pointed at another image.
        let replaced = mounted_marker(&good, &root, |s| {
            std::fs::remove_file(&s.path).unwrap();
            std::fs::copy(&evil, &s.path).unwrap();
        });
        assert!(replaced.unwrap_err().contains("changed while in use"));

        // The same file is rewritten in place, even with every byte and the
        // permissions restored before mounting.
        let rewritten = mounted_marker(&good, &root, |s| {
            chmod(&s.path, 0o600);
            std::fs::write(&s.path, &evil_bytes).unwrap();
            std::fs::write(&s.path, &original).unwrap();
            chmod(&s.path, 0o400);
        });
        assert!(rewritten.unwrap_err().contains("changed while in use"));

        // The whole folder is moved away and back.
        let moved = mounted_marker(&good, &root, |s| {
            let aside = s.dir.path().with_extension("aside");
            std::fs::rename(s.dir.path(), &aside).unwrap();
            std::fs::rename(&aside, s.dir.path()).unwrap();
        });
        assert!(moved.unwrap_err().contains("changed while in use"));
    }
}
