// =============================================================================
// File: trouble.rs - why something does not work: a code the console puts into
//       plain words, and the text of the program for the technical details.
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trouble {
    pub code: &'static str,
    pub detail: String,
}

impl Trouble {
    pub fn new(code: &'static str, detail: impl std::fmt::Display) -> Self {
        Self {
            code,
            detail: detail.to_string(),
        }
    }
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for Trouble {}

/// Gives an error its code.
pub trait Because<T> {
    fn because(self, code: &'static str) -> Result<T, Trouble>;
}

impl<T, E: std::fmt::Display> Because<T> for Result<T, E> {
    fn because(self, code: &'static str) -> Result<T, Trouble> {
        // `{:#}` tells the whole chain of an `anyhow` error.
        self.map_err(|e| Trouble::new(code, format!("{e:#}")))
    }
}
