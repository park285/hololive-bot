#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Targets(Vec<u16>);

impl Targets {
    pub fn from_advance(minutes: u16) -> Option<Self> {
        Some(Self(match minutes {
            1 => vec![1],
            2 => vec![2, 1],
            3 => vec![3, 1],
            4..=1440 => vec![minutes, 3, 1],
            _ => return None,
        }))
    }

    pub fn as_slice(&self) -> &[u16] {
        &self.0
    }
}

impl Default for Targets {
    fn default() -> Self {
        Self(vec![5, 3, 1])
    }
}
