//! Stands in for the authenticators that come next: every request ends with
//! "nothing to answer it with", and the page gets a `NotAllowedError`.

use crate::webauthn::{Answer, Failure, Job, Progress};

pub struct Running;

impl Running {
    pub fn answer(&self, _: Answer) {}
}

pub fn start(_: Job, report: impl Fn(Progress) + Send + 'static) -> Running {
    report(Progress::Done(Err(Failure::refused(
        "nothing to answer it with",
    ))));
    Running
}
