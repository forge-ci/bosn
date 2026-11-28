//! forge-events: the fleet event envelope (RED stub: nothing parses yet).

pub const KINDS: &[&str] = &[
    "job.queued", "job.assigned", "job.started", "job.step", "job.log", "job.completed",
    "vm.booted", "vm.suspended", "vm.resumed", "vm.oom", "vm.destroyed", "mem.sample",
    "route.decision", "hold.on", "hold.off", "seed.promoted", "policy.changed", "toggle.set",
    "node.health", "resync",
];

#[derive(Debug)]
pub enum Event {}

#[derive(Debug)]
pub enum Body {
    Known(Event),
    Unknown { kind: String, data: serde_json::Value },
}

#[derive(Debug)]
pub struct Envelope {
    pub body: Body,
}

impl Envelope {
    pub fn kind(&self) -> &str {
        ""
    }
    pub fn known(&self) -> Option<&Event> {
        None
    }
}

impl serde::Serialize for Envelope {
    fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom("not implemented"))
    }
}

impl<'de> serde::Deserialize<'de> for Envelope {
    fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Err(serde::de::Error::custom("not implemented"))
    }
}

pub fn schema_json() -> String {
    String::new()
}

pub fn typescript() -> String {
    String::new()
}
