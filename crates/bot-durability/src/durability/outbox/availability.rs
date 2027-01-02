#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrisAvailability {
    Ready,
    Probe,
    Unavailable,
}
