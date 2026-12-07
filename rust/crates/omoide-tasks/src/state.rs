//! In-memory task progress and failures (`app/tasks/state.py`), shared
//! with the API.

use serde_json::{Map, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};

const MAX_TRACKED_FAILURE_TASKS: usize = 5;
const MAX_FAILURES_PER_TASK: usize = 500;

#[derive(Debug, Clone, PartialEq)]
pub struct TaskFailure {
    pub path: String,
    pub reason: String,
}

/// Progress entry: `current_item`, `current_step` and extras (merge counters).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Progress {
    pub current_item: Option<String>,
    pub current_step: Option<String>,
    pub extras: Map<String, Value>,
}

static PROGRESS: LazyLock<Mutex<HashMap<String, Progress>>> = LazyLock::new(Default::default);
/// Per task, insertion-ordered (oldest first), like the `OrderedDict`.
type FailureLog = VecDeque<(String, Vec<TaskFailure>)>;
static FAILURES: LazyLock<Mutex<FailureLog>> = LazyLock::new(Default::default);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `set_task_progress`: `None` leaves a field unchanged; null extras are
/// ignored.
pub fn set_task_progress(task_id: &str, current_item: Option<&str>, current_step: Option<&str>) {
    set_task_progress_extras(task_id, current_item, current_step, Map::new());
}

pub fn set_task_progress_extras(
    task_id: &str,
    current_item: Option<&str>,
    current_step: Option<&str>,
    extras: Map<String, Value>,
) {
    let mut all = lock(&PROGRESS);
    let entry = all.entry(task_id.to_string()).or_default();
    if let Some(item) = current_item {
        entry.current_item = Some(item.to_string());
    }
    if let Some(step) = current_step {
        entry.current_step = Some(step.to_string());
    }
    for (key, value) in extras {
        if key == "current_item" || key == "current_step" || value.is_null() {
            continue;
        }
        entry.extras.insert(key, value);
    }
}

pub fn clear_task_progress(task_id: &str) {
    lock(&PROGRESS).remove(task_id);
}

pub fn get_task_progress(task_id: &str) -> Option<Progress> {
    lock(&PROGRESS).get(task_id).cloned()
}

/// `record_task_failure`: keeps the 5 most recently failing tasks and the
/// last 500 failures of each.
pub fn record_task_failure(task_id: &str, path: &str, reason: &str) {
    {
        let mut all = lock(&FAILURES);
        let mut failures = match all.iter().position(|(id, _)| id == task_id) {
            Some(i) => all.remove(i).map(|(_, f)| f).unwrap_or_default(),
            None => Vec::new(),
        };
        failures.push(TaskFailure {
            path: path.to_string(),
            reason: reason.to_string(),
        });
        // Python trims the task window first, then the list.
        all.push_back((task_id.to_string(), failures));
        while all.len() > MAX_TRACKED_FAILURE_TASKS {
            all.pop_front();
        }
        if let Some((_, f)) = all.back_mut()
            && f.len() > MAX_FAILURES_PER_TASK
        {
            f.remove(0);
        }
    }
    set_task_progress(task_id, Some(path), Some("error"));
}

pub fn get_task_failures(task_id: &str) -> Vec<TaskFailure> {
    lock(&FAILURES)
        .iter()
        .find(|(id, _)| id == task_id)
        .map(|(_, f)| f.clone())
        .unwrap_or_default()
}

pub fn get_failure_count(task_id: &str) -> usize {
    lock(&FAILURES)
        .iter()
        .find(|(id, _)| id == task_id)
        .map_or(0, |(_, f)| f.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_and_failure_windows() {
        set_task_progress("t-a", None, Some("preparing"));
        set_task_progress("t-a", Some("x.jpg"), None);
        let p = get_task_progress("t-a").unwrap();
        assert_eq!(
            (p.current_item.as_deref(), p.current_step.as_deref()),
            (Some("x.jpg"), Some("preparing"))
        );
        clear_task_progress("t-a");
        assert!(get_task_progress("t-a").is_none());

        for i in 0..505 {
            record_task_failure("t-b", &format!("{i}"), "r");
        }
        assert_eq!(get_failure_count("t-b"), 500);
        assert_eq!(get_task_failures("t-b")[0].path, "5");
        assert_eq!(
            get_task_progress("t-b").unwrap().current_step.as_deref(),
            Some("error")
        );
        for t in ["t-c", "t-d", "t-e", "t-f", "t-g"] {
            record_task_failure(t, "p", "r");
        }
        assert_eq!(get_failure_count("t-b"), 0);
        assert_eq!(get_failure_count("t-g"), 1);
    }
}
