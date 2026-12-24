//! Small, platform-neutral contracts shared by the host shell and pages.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RequestId(pub(crate) u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SessionId(pub(crate) u64);

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlatformEvent {
    Command { id: u16, code: u16 },
    Layout,
    Reopen,
    Shutdown,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostEvent {
    Platform(PlatformEvent),
    WorkerFinished { request: RequestId },
    Timer { id: u32 },
    Cancelled { request: RequestId },
}
