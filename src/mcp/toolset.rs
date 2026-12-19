use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Toolset {
    Inspect,
    Manage,
    Execute,
    Teardown,
}

pub const VALID_TOOLSETS: [Toolset; 4] = [
    Toolset::Inspect,
    Toolset::Manage,
    Toolset::Execute,
    Toolset::Teardown,
];

impl Toolset {
    pub fn as_str(self) -> &'static str {
        match self {
            Toolset::Inspect => "inspect",
            Toolset::Manage => "manage",
            Toolset::Execute => "execute",
            Toolset::Teardown => "teardown",
        }
    }

    pub fn parse(value: &str) -> Option<Toolset> {
        let trimmed = value.trim();
        VALID_TOOLSETS
            .into_iter()
            .find(|toolset| toolset.as_str() == trimmed)
    }
}

impl fmt::Display for Toolset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
