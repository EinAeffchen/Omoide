use omoide_types::{ProcessingTaskRead, TaskStatus};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskSnapshot {
    pub active: Vec<ProcessingTaskRead>,
    pub last_completed: HashMap<String, ProcessingTaskRead>,
    pub completion_counters: HashMap<String, u64>,
    pub global_completion_count: u64,
    pub error: Option<String>,
    pub now_ms: f64,
    baseline: Option<HashMap<String, String>>,
    progress: HashMap<String, (i64, f64)>,
}
impl TaskSnapshot {
    pub fn initialized(&self) -> bool {
        self.baseline.is_some()
    }
    pub fn blocks_profile_changes(&self) -> bool {
        !self.initialized()
            || self.error.is_some()
            || self.active.iter().any(|task| {
                matches!(
                    task.status,
                    TaskStatus::Pending | TaskStatus::Running | TaskStatus::Pausing
                )
            })
    }
    pub fn apply(
        &mut self,
        active: Vec<ProcessingTaskRead>,
        completed: Vec<ProcessingTaskRead>,
        now_ms: f64,
    ) {
        let next = completed
            .iter()
            .map(|t| (t.task_type.clone(), t.id.clone()))
            .collect();
        if let Some(previous) = &self.baseline {
            for task in completed {
                if previous.get(&task.task_type) != Some(&task.id) {
                    *self
                        .completion_counters
                        .entry(task.task_type.clone())
                        .or_default() += 1;
                    self.global_completion_count += 1;
                    self.last_completed.insert(task.task_type.clone(), task);
                }
            }
        }
        self.baseline = Some(next);
        for task in &active {
            let value = effective_counts(task).0;
            let entry = self
                .progress
                .entry(task.id.clone())
                .or_insert((value, now_ms));
            if entry.0 != value {
                *entry = (value, now_ms);
            }
        }
        self.progress
            .retain(|id, _| active.iter().any(|t| &t.id == id));
        self.active = active;
        self.now_ms = now_ms;
        self.error = None;
    }
    pub fn version(&self, types: &[&str]) -> u64 {
        if types.is_empty() {
            self.global_completion_count
        } else {
            types
                .iter()
                .map(|t| self.completion_counters.get(*t).copied().unwrap_or(0))
                .sum()
        }
    }
    pub fn running(&self, kind: &str) -> bool {
        self.active.iter().any(|t| {
            t.task_type == kind
                && matches!(
                    t.status,
                    TaskStatus::Running | TaskStatus::Pending | TaskStatus::Pausing
                )
        })
    }
    pub fn processor_running(&self) -> bool {
        [
            "run_processor",
            "run_processor_for_media",
            "auto_tag_custom",
        ]
        .iter()
        .any(|key| self.running(key))
    }
    pub fn progress(&self, task: &ProcessingTaskRead) -> TaskProgress {
        let (processed, total) = effective_counts(task);
        let stale = self
            .progress
            .get(&task.id)
            .is_none_or(|(_, changed)| self.now_ms - changed > 8000.0);
        let indeterminate = task.status == TaskStatus::Running
            && (total == 0 || stale || task.current_step.as_deref() == Some("indexing"));
        TaskProgress {
            processed,
            total,
            percent: percent(processed, total),
            indeterminate,
            merging: has_merge(task),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TaskProgress {
    pub processed: i64,
    pub total: i64,
    pub percent: f64,
    pub indeterminate: bool,
    pub merging: bool,
}
fn has_merge(t: &ProcessingTaskRead) -> bool {
    t.task_type == "cluster_persons"
        && t.merge_total.is_some_and(|n| n > 0)
        && t.merge_processed.is_some()
}
fn effective_counts(t: &ProcessingTaskRead) -> (i64, i64) {
    if has_merge(t) {
        (
            t.merge_processed.unwrap_or(0).max(0),
            t.merge_total.unwrap_or(0).max(0),
        )
    } else {
        (t.processed.max(0), t.total.max(0))
    }
}
pub fn percent(processed: i64, total: i64) -> f64 {
    if total > 0 {
        (processed as f64 / total as f64 * 100.0)
            .round()
            .clamp(0.0, 100.0)
    } else {
        0.0
    }
}
pub fn poll_delay(failures: u32) -> u32 {
    2000_u32
        .saturating_mul(2_u32.saturating_pow(failures.min(4)))
        .min(30000)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn task(id: &str, kind: &str) -> ProcessingTaskRead {
        serde_json::from_value(serde_json::json!({"id":id,"task_type":kind,"status":"running","total":10,"processed":2,"created_at":"2026-01-01T00:00:00"})).unwrap()
    }
    #[test]
    fn baseline_and_fast_completions_increment_only_relevant_versions() {
        let mut s = TaskSnapshot::default();
        s.apply(vec![], vec![task("old", "scan")], 0.0);
        assert_eq!(s.version(&[]), 0);
        s.apply(
            vec![],
            vec![task("fast", "scan"), task("processor", "run_processor")],
            2000.0,
        );
        assert_eq!(s.version(&[]), 2);
        assert_eq!(s.version(&["scan"]), 1);
        assert_eq!(s.version(&["unknown"]), 0);
        s.apply(
            vec![],
            vec![task("fast", "scan"), task("processor", "run_processor")],
            4000.0,
        );
        assert_eq!(s.version(&[]), 2);
    }
    #[test]
    fn progress_tracks_stalls_then_recovers_and_uses_merge_counts() {
        let mut s = TaskSnapshot::default();
        let mut t = task("a", "cluster_persons");
        s.apply(vec![t.clone()], vec![], 0.0);
        assert_eq!(s.progress(&t).percent, 20.0);
        s.apply(vec![t.clone()], vec![], 9000.0);
        assert!(s.progress(&t).indeterminate);
        t.merge_total = Some(8);
        t.merge_processed = Some(4);
        s.apply(vec![t.clone()], vec![], 10000.0);
        assert!(!s.progress(&t).indeterminate);
        assert_eq!(s.progress(&t).percent, 50.0);
        t.current_step = Some("indexing".into());
        assert!(s.progress(&t).indeterminate);
        assert_eq!(poll_delay(0), 2000);
        assert_eq!(poll_delay(2), 8000);
        assert_eq!(poll_delay(u32::MAX), 30000);
    }

    #[test]
    fn paused_runs_retain_progress_without_blocking_other_processors() {
        let mut snapshot = TaskSnapshot::default();
        let mut t = task("saved", "run_processor");
        t.status = TaskStatus::Paused;
        t.processor_name = Some("auto_tagger".into());
        t.force = Some(true);
        snapshot.apply(vec![t.clone()], vec![], 0.0);
        assert!(!snapshot.processor_running());
        snapshot.apply(vec![t.clone()], vec![], 10000.0);
        assert_eq!(snapshot.progress(&t).percent, 20.0);
        assert!(!snapshot.progress(&t).indeterminate);
        t.status = TaskStatus::Pausing;
        snapshot.apply(vec![t], vec![], 12000.0);
        assert!(
            snapshot.processor_running(),
            "a pausing worker must still be allowed to finish"
        );
    }
}
