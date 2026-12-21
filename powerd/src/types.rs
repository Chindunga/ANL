use alloc::string::String;

/// Client identifier. [`SYSTEM_CLIENT`] is the kernel/daemon itself.
pub type ClientId = u32;
pub const SYSTEM_CLIENT: ClientId = 0;
pub type AssertId = u64;

/// Token for a pending platform power-change notification. It must be
/// answered with allow (or deny, for idle-sleep queries only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AckToken(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AssertKind {
    /// Blocks idle sleep. Does not block lid close or a low-battery sleep.
    PreventUserIdleSystemSleep,
    /// Blocks sleep entirely while on AC power.
    PreventSystemSleep,
    PreventDisplaySleep,
}

impl AssertKind {
    pub const ALL: [AssertKind; 3] = [
        AssertKind::PreventUserIdleSystemSleep,
        AssertKind::PreventSystemSleep,
        AssertKind::PreventDisplaySleep,
    ];
    pub(crate) fn bit(self) -> u8 {
        match self {
            AssertKind::PreventUserIdleSystemSleep => 1,
            AssertKind::PreventSystemSleep => 2,
            AssertKind::PreventDisplaySleep => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepReason {
    Idle,
    LidClosed,
    PowerButton,
    LowBattery,
    DarkWakeExpired,
    Requested,
}

impl SleepReason {
    /// Idle-style sleeps can be vetoed by assertions; the rest cannot.
    pub fn is_forced(self) -> bool {
        matches!(
            self,
            SleepReason::LidClosed | SleepReason::PowerButton | SleepReason::LowBattery
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeKind {
    /// A user-visible wake (key, lid open, power button).
    Full,
    /// A maintenance wake with no user present (timer, network).
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerSource {
    Ac,
    Battery,
}

/// Lifecycle phase told to registered clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Quiesce now. Must be acknowledged before the deadline.
    WillSleep,
    /// Wake has begun; devices may not be up yet. No ack.
    WillPowerOn,
    /// Wake is complete. No ack.
    HasPoweredOn(WakeKind),
}

/// Events from the platform backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PowerEvent {
    /// Idle-sleep query; answer with allow or deny.
    CanSleep { token: AckToken },
    /// Sleep is happening; answer allow after quiescing.
    WillSleep { token: AckToken, reason: SleepReason },
    WillPowerOn,
    HasPoweredOn { wake: WakeKind },
    UserActivity,
    PowerSourceChanged(PowerSource),
}

/// What the caller must do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Allow(AckToken),
    Deny(AckToken),
    /// Ask the platform to sleep (dark-wake time box expired).
    RequestSleep(SleepReason),
    /// Tell a client about a lifecycle phase. `seq` is echoed in `client_ack`.
    Notify { client: ClientId, phase: Phase, seq: u64 },
    /// Hold or drop the platform-level assertion for this kind.
    SetPlatformAssertion { kind: AssertKind, on: bool },
    /// Watchdog released an assertion that outlived its allowed age.
    AssertionForceReleased { id: AssertId, owner: ClientId, kind: AssertKind },
    /// A client missed the pre-sleep deadline and sleep went ahead.
    HookTimedOut { client: ClientId },
    /// A new central policy decision for mechanism providers to apply.
    PolicyUpdated(crate::policy::PolicyDecision),
    /// Event arrived in a state where it makes no sense.
    Anomaly(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PowerError {
    NoSuchAssertion,
    NotOwner,
    TooManyAssertions,
    EmptyName,
    NoSuchNode,
    BadState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub id: AssertId,
    pub owner: ClientId,
    pub kind: AssertKind,
    pub name: String,
    pub age_ms: u64,
}
