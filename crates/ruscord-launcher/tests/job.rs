//! In a program of its own, because a process can't leave a job again.

use ruscord_launcher::procs::ends_with_job;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Never closed: that would end this test.
fn enter_job(flags: u32) {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = flags;
        assert_ne!(SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const info).cast(), std::mem::size_of_val(&info) as u32), 0);
        assert_ne!(AssignProcessToJobObject(job, GetCurrentProcess()), 0);
    }
}

#[test]
fn it_is_known_whether_the_job_ends_us() {
    enter_job(JOB_OBJECT_LIMIT_BREAKAWAY_OK);
    assert!(!ends_with_job());
    enter_job(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE);
    assert!(ends_with_job());
}
