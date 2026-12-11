# F9.5a spikes (inert reference copies, not part of the workspace or CI).
#
#  zipprobe-main.rs.txt / zipprobe-Cargo.toml.txt  S3/S4: scratch crate (rename to main.rs / Cargo.toml in an empty
#                                                  folder OUTSIDE the repository; needs network for `zip 9.9.0`).
#                                                  cargo build --release; zipprobe fixtures | fuzz 400000 | dump x.zip
#  fsx-spikes.rs.txt                               S1/S1b/S1c/S2/S5: append to rust/agent-monitor-ui/src/update_helper/fsx.rs
#                                                  of a DISPOSABLE COPY of the tree (never of the repository), then
#                                                  cargo test --no-run and run the test executable with the variables below.
#
# Variables of the spike tests (names of the tests: update_helper::fsx::spike::<name>):
#   s1_rename_swap_of_running_images   S1_APP=<folder with RUNNING agent-usage-monitor.exe and bridge>  S1_NEW=<folder with new versions>
#   s1b_file_held_without_delete_sharing  S1B_APP=<folder>   (another process holds the bridge open with FileShare.Read)
#   s1c_onedrive_placeholders          S1C_APP=<OneDrive folder with online-only copies>  S1_NEW=...
#   s2_probe_locations                 S2_PATHS=<semicolon separated folders>   (e.g. a USB stick: E:\aum-test)
#   s5_space_and_failure_cleanup       S5_DIR=<folder>
#
# To test a removable or network volume, run s2_probe_locations with S2_PATHS pointing at it and send the output.
