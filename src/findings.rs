//! What the analysis produces: one Finding per thing worth telling the user.
use eframe::egui::Color32;

use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Severity {
    Critical,
    Warning,
    Good,
    Tip,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Critical => "CRITICAL",
            Severity::Warning => "WARNING",
            Severity::Good => "GOOD",
            Severity::Tip => "TIP",
        }
    }
    pub fn color(self) -> Color32 {
        match self {
            Severity::Critical => theme::red(),
            Severity::Warning => theme::amber(),
            Severity::Good => theme::good(),
            Severity::Tip => theme::azure(),
        }
    }
}

// How much to trust a finding.
pub const MEASURED: &str = "Measured on this PC";
pub const EXACT: &str = "Exact model spec";
pub const FAMILY: &str = "Family baseline";
pub const GENERIC: &str = "Generic estimate";
pub const COMMUNITY: &str = "Community reports";

#[derive(Clone, Debug)]
pub struct Finding {
    pub id: String,
    pub severity: Severity,
    pub category: String,
    pub title: String,
    pub what: String,
    pub why: String,
    pub impact: String,
    pub steps: Vec<String>,
    pub undo: String,
    pub source: String,
}

impl Finding {
    pub fn new(id: &str, severity: Severity, category: &str, title: impl Into<String>) -> Self {
        Self { id: id.into(), severity, category: category.into(), title: title.into(), what: String::new(),
               why: String::new(), impact: String::new(), steps: Vec::new(), undo: String::new(), source: MEASURED.into() }
    }
    pub fn good(id: &str, category: &str, title: impl Into<String>, what: impl Into<String>) -> Self {
        Self::new(id, Severity::Good, category, title).what(what)
    }
    /// Identity used when the user marks a finding as intentional. It includes the title, so if the situation
    /// changes (for example 144 Hz becomes 60 Hz) the finding comes back instead of staying hidden.
    pub fn key(&self) -> String { format!("{}|{}", self.id, self.title) }
    pub fn what(mut self, s: impl Into<String>) -> Self { self.what = s.into(); self }
    pub fn why(mut self, s: impl Into<String>) -> Self { self.why = s.into(); self }
    pub fn impact(mut self, s: impl Into<String>) -> Self { self.impact = s.into(); self }
    pub fn undo(mut self, s: impl Into<String>) -> Self { self.undo = s.into(); self }
    pub fn source(mut self, s: impl Into<String>) -> Self { self.source = s.into(); self }
    pub fn steps<S: AsRef<str>>(mut self, steps: &[S]) -> Self {
        self.steps = steps.iter().map(|s| s.as_ref().to_string()).collect();
        self
    }
}

pub fn sort(findings: &mut [Finding]) {
    findings.sort_by_key(|f| f.severity); // stable: keeps rule order inside a severity
}
