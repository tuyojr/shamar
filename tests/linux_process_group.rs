use shamar::linux::{kill_process_group, process_group_exists, terminate_process_group};
use std::io::ErrorKind;

#[test]
fn process_group_helpers_reject_ids_that_can_signal_all_processes() {
    for group in [i32::MIN, -1, 0, 1] {
        assert_eq!(
            terminate_process_group(group)
                .expect_err("unsafe process group ID must be rejected")
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            kill_process_group(group)
                .expect_err("unsafe process group ID must be rejected")
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            process_group_exists(group)
                .expect_err("unsafe process group ID must be rejected")
                .kind(),
            ErrorKind::InvalidInput
        );
    }
}
