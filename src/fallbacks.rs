//! Synchronous, thread-local diagnostics. Only static operation names cross
//! the boundary, never template source, variable values or Python objects.

use std::cell::RefCell;
use std::collections::BTreeMap;

pub type Report = BTreeMap<&'static str, BTreeMap<&'static str, u64>>;

thread_local! {
    static REPORTS: RefCell<Vec<Report>> = const { RefCell::new(Vec::new()) };
}

pub fn start() {
    REPORTS.with_borrow_mut(|reports| reports.push(Report::new()));
}

pub fn finish() -> Option<Report> {
    REPORTS.with_borrow_mut(Vec::pop)
}

#[inline]
pub fn record(category: &'static str, operation: &'static str) {
    REPORTS.with_borrow_mut(|reports| {
        for report in reports {
            *report
                .entry(category)
                .or_default()
                .entry(operation)
                .or_default() += 1;
        }
    });
}
