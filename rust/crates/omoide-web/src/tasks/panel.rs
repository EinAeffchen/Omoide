use super::{model::percent, use_task_events};
use crate::{
    api::{
        ApiClient, RequestAbort,
        tasks::{Job, Processor, step_label, task_label},
    },
    config::RuntimeConfig,
    ui::{
        Button, ButtonVariant, Dialog, Drawer, Icon, IconKind, LinearProgress, Snackbar, Switch,
        Tone,
    },
};
use dioxus::prelude::*;
use omoide_types::{ProcessingTaskRead, TaskStatus};

const SEEN_SCAN: &str = "smol_lastSeenScanTaskId";
#[derive(Clone, PartialEq)]
struct Notice {
    message: String,
    tone: Tone,
    failure_task: Option<String>,
}
enum Action {
    Job(Job),
    Processor(Processor, bool),
    Cancel(String),
    Pause(String),
    Resume(String),
}

#[component]
pub fn TaskControls() -> Element {
    let config = use_context::<RuntimeConfig>();
    let api = use_context::<ApiClient>();
    let events = use_task_events(!config.presentation_mode);
    let snapshot = (events.snapshot)();
    let mut open = use_signal(|| false);
    let mut expanded = use_signal(|| false);
    let mut force = use_signal(|| false);
    let mut pending = use_signal(|| false);
    let mut notice = use_signal(|| None::<Notice>);
    let mut failure_id = use_signal(|| None::<String>);
    let mut observed_scan = use_signal(load_seen_scan);
    let mut scan_id = use_signal(|| None::<String>);
    let mut notified_scan = use_signal(|| None::<String>);
    let mut scan_failures = use_resource(move || {
        let id = scan_id();
        async move {
            if let Some(id) = id {
                let abort = RequestAbort::new();
                api.task_failures(&id, abort.signal())
                    .await
                    .map(|entries| Some((id, entries)))
            } else {
                Ok(None)
            }
        }
    });
    use_effect(move || {
        let task = events.snapshot.read().last_completed.get("scan").cloned();
        if let Some(task) = task
            && observed_scan.peek().as_ref() != Some(&task.id)
        {
            observed_scan.set(Some(task.id.clone()));
            scan_id.set(Some(task.id));
        }
    });
    use_effect(move || {
        if let Some(Ok(Some((id, entries)))) = scan_failures()
            && scan_id().as_ref() == Some(&id)
        {
            save_seen_scan(&id);
            if notified_scan.peek().as_ref() != Some(&id) {
                notified_scan.set(Some(id.clone()));
                if !entries.is_empty() {
                    notice.set(Some(Notice {
                        message: crate::i18n::tr(
                            "Scan skipped {0} files.",
                            &[("0", entries.len().to_string())],
                        ),
                        tone: Tone::Error,
                        failure_task: Some(id),
                    }));
                }
            }
        }
    });
    let released = use_callback(move |_| pending.set(false));
    let act = use_callback(move |action: Action| {
        if *pending.peek() || config.presentation_mode {
            return;
        }
        pending.set(true);
        spawn(async move {
            let (result, message) = match action {
                Action::Job(job) => (
                    api.start_job(job).await.map(|_| ()),
                    crate::i18n::tr("{0} started", &[("0", task_label(job.key()).to_owned())]),
                ),
                Action::Processor(processor, forced) => (
                    api.run_processor(processor, forced).await.map(|_| ()),
                    crate::i18n::tr(
                        if forced {
                            "{0} started (reprocessing all files)"
                        } else {
                            "{0} started"
                        },
                        &[("0", processor.label().to_owned())],
                    ),
                ),
                Action::Cancel(id) => (
                    api.cancel_task(&id).await,
                    crate::i18n::text("Task cancelled").into(),
                ),
                Action::Pause(id) => (
                    api.pause_task(&id).await,
                    crate::i18n::text("Pause requested. The current file will finish first.")
                        .into(),
                ),
                Action::Resume(id) => (
                    api.resume_task(&id).await,
                    crate::i18n::text("Processor run resumed from saved progress").into(),
                ),
            };
            notice.set(Some(match result {
                Ok(()) => Notice {
                    message,
                    tone: Tone::Success,
                    failure_task: None,
                },
                Err(error) => Notice {
                    message: error.message,
                    tone: Tone::Error,
                    failure_task: None,
                },
            }));
            events.refresh_then(released);
        });
    });
    let view = use_callback(move |id: String| failure_id.set(Some(id)));
    let count = snapshot
        .active
        .iter()
        .filter(|t| {
            matches!(
                t.status,
                TaskStatus::Pending | TaskStatus::Running | TaskStatus::Pausing
            )
        })
        .count();
    let disabled = pending() || snapshot.error.is_some() || !snapshot.initialized();
    let scan_entries = scan_failures()
        .and_then(Result::ok)
        .flatten()
        .filter(|(id, _)| scan_id().as_ref() == Some(id))
        .map(|(_, entries)| entries)
        .unwrap_or_default();
    rsx! {
        button {r#type:"button",class:if count>0{"task-status-button running"}else{"task-status-button"},aria_label:crate::i18n::t("Tasks"),title:crate::i18n::t("Tasks: start and follow background jobs"),aria_haspopup:"dialog",aria_expanded:open().to_string(),onclick:move |_|open.set(true),
            Icon{kind:IconKind::Tasks}
            span{class:"task-button-label",{crate::i18n::t("Tasks")}}
            if count>0 {span{class:"task-count",aria_label:crate::i18n::tr("Active tasks: {0}", &[("0", format!("{:}", count))]),"{count}"}}
        }
        Drawer{open:open(),right:true,title:crate::i18n::t("Tasks"),onclose:move |_|open.set(false),
            div{class:"tasks-panel",
                if let Some(value)=notice(){TaskNotice{value,onclose:move |_|notice.set(None),onview:view}}
                if !snapshot.initialized() && snapshot.error.is_none(){p{role:"status",{crate::i18n::t("Loading task status…")}}}
                if let Some(error)=snapshot.error.clone(){
                    div{class:"task-warning",role:"alert",p{{crate::i18n::tr("Task status unavailable: {0}", &[("0", error.to_string())])}}Button{onclick:move |_|events.refresh(),{crate::i18n::t("Retry task status")}}}
                }
                if let Some(Err(error))=scan_failures(){div{class:"task-warning",role:"alert",p{{crate::i18n::tr("Could not load scan failures: {0}", &[("0", format!("{:}", error))])}}Button{onclick:move |_|scan_failures.restart(),{crate::i18n::t("Retry scan details")}}}}
                if !scan_entries.is_empty(){div{class:"task-warning",p{{crate::i18n::tr("Last scan skipped {0} files.", &[("0", format!("{:}", scan_entries.len()))])}}Button{onclick:move |_|if let Some(id)=scan_id(){view.call(id)},{crate::i18n::t("View scan failures")}}}}
                section{aria_label:crate::i18n::t("Active tasks"),
                    h3{{crate::i18n::t("Active Tasks")}}
                    if snapshot.active.is_empty() && snapshot.initialized(){p{class:"task-muted",{crate::i18n::t("No active tasks.")}}}
                    for task in snapshot.active.clone(){
                        TaskRow{key:"{task.id}",progress:snapshot.progress(&task),task,busy:disabled,resume_blocked:snapshot.processor_running(),oncancel:move |id|act.call(Action::Cancel(id)),onpause:move |id|act.call(Action::Pause(id)),onresume:move |id|act.call(Action::Resume(id)),onfailures:view}
                    }
                }
                section{aria_label:crate::i18n::t("Jobs"),h3{{crate::i18n::t("Jobs")}}
                    for job in Job::ALL.into_iter().filter(|job|!job.needs_people() || config.enable_people){
                        button{r#type:"button",class:"task-action",disabled:disabled || snapshot.running(job.key()),onclick:move |_|act.call(Action::Job(job)),"{job.action_label()}"}
                    }
                }
                section{aria_label:crate::i18n::t("Individual Processors"),
                    button{r#type:"button",class:"task-disclosure",aria_expanded:expanded().to_string(),onclick:move |_|expanded.toggle(),{crate::i18n::t("Individual Processors")} span{aria_hidden:"true",if expanded(){"−"}else{"+"}}}
                    if expanded(){
                        p{class:"task-muted",if force(){{crate::i18n::t("Will reprocess every file, including ones already run. Assigned faces are kept; only unassigned ones are redone.")}}else{{crate::i18n::t("Runs on unprocessed items only. Use select mode to rerun on specific files.")}}}
                        p{class:"task-muted",{crate::i18n::t("Pause and resume individual processor runs here, even after restarting Omoide. Completed files stay done; Cancel discards the remaining run. Resume uses your current processor settings.")}}
                        Switch{label:crate::i18n::t("Force reprocess all files"),checked:force(),disabled:disabled || snapshot.processor_running(),onchange:move |value|force.set(value)}
                        for processor in Processor::ALL {
                            button{r#type:"button",class:"task-action",disabled:disabled || snapshot.processor_running() || snapshot.active.iter().any(|t| t.status == TaskStatus::Paused && t.processor_name.as_deref() == Some(processor.key())),onclick:move |_|act.call(Action::Processor(processor,force())),"{processor.label()}"}
                        }
                    }
                }
                p{class:"task-muted task-version",{crate::i18n::tr("Version {0}", &[("0", config.app_version.to_string())])}}
            }
        }
        if !open() && let Some(value)=notice(){div{class:"tasks-notification",TaskNotice{value,onclose:move |_|notice.set(None),onview:view}}}
        TaskFailures{task:failure_id}
    }
}

/// The dialog listing what a task skipped or could not process; open while
/// `task` holds an id.
#[component]
pub fn TaskFailures(mut task: Signal<Option<String>>) -> Element {
    let api = use_context::<ApiClient>();
    let mut failures = use_resource(move || {
        let id = task();
        async move {
            if let Some(id) = id {
                let abort = RequestAbort::new();
                api.task_failures(&id, abort.signal())
                    .await
                    .map(|entries| Some((id, entries)))
            } else {
                Ok(None)
            }
        }
    });
    let entries = failures()
        .and_then(Result::ok)
        .flatten()
        .filter(|(id, _)| task().as_ref() == Some(id))
        .map(|(_, entries)| entries)
        .unwrap_or_default();
    rsx! {
        Dialog{open:task().is_some(),title:crate::i18n::tr("Skipped Files ({0})", &[("0", format!("{:}", entries.len()))]),onclose:move |_|task.set(None),
            if failures.pending(){p{role:"status",{crate::i18n::t("Loading skipped files…")}}}
            if let Some(Err(error))=failures(){div{role:"alert",p{{crate::i18n::tr("Could not load failure details: {0}", &[("0", format!("{:}", error))])}}Button{onclick:move |_|failures.restart(),{crate::i18n::t("Retry failure details")}}}}
            else if !failures.pending(){
                if entries.is_empty(){p{{crate::i18n::t("No failures recorded for this task.")}}}
                ul{class:"task-failures",for (index,entry) in entries.into_iter().enumerate(){li{key:"{index}",p{class:"task-file","{entry.path}"}p{class:"task-muted",{crate::i18n::t(&entry.reason)}}}}}
            }
            if let Some(id)=task(){p{class:"task-muted task-file",{crate::i18n::tr("Task: {0}", &[("0", id.to_string())])}}}
            div{class:"ui-dialog-actions",Button{onclick:move |_|task.set(None),{crate::i18n::t("Close")}}}
        }
    }
}

#[component]
fn TaskNotice(value: Notice, onclose: EventHandler<()>, onview: EventHandler<String>) -> Element {
    let action=value.failure_task.map(|id|rsx!{Button{variant:ButtonVariant::Quiet,onclick:move |_|onview.call(id.clone()),{crate::i18n::t("View")}}});
    rsx! {Snackbar{message:value.message,tone:value.tone,onclose,action}}
}

#[component]
fn TaskRow(
    task: ProcessingTaskRead,
    progress: super::model::TaskProgress,
    busy: bool,
    resume_blocked: bool,
    oncancel: EventHandler<String>,
    onpause: EventHandler<String>,
    onresume: EventHandler<String>,
    onfailures: EventHandler<String>,
) -> Element {
    let title = task
        .processor_name
        .as_deref()
        .map(|name| {
            let label = Processor::ALL
                .into_iter()
                .find(|p| p.key() == name)
                .map_or(name, |p| p.label());
            format!(
                "{label}{}",
                if task.force == Some(true) {
                    crate::i18n::text(" (all files)")
                } else {
                    ""
                }
            )
        })
        .unwrap_or_else(|| task_label(&task.task_type).to_owned());
    let resumable = task.processor_name.is_some() || task.task_type == "rebuild_clip_index";
    let running = task.status == TaskStatus::Running;
    let percentage = if progress.indeterminate {
        "…".to_owned()
    } else {
        format!("{}%", progress.percent)
    };
    let total = if progress.total > 0 {
        progress.total.to_string()
    } else {
        "?".into()
    };
    let status = match task.status {
        TaskStatus::Pending => "pending",
        TaskStatus::Running => "running",
        TaskStatus::Cancelled => "cancelled",
        TaskStatus::Completed => "completed",
        TaskStatus::Failed => "failed",
        TaskStatus::Pausing => "pausing",
        TaskStatus::Paused => "paused",
    };
    let cancel_id = task.id.clone();
    let pause_id = task.id.clone();
    let resume_id = task.id.clone();
    let failures_id = task.id.clone();
    let current = task
        .current_item
        .as_deref()
        .map(|p| p.rsplit(['\\', '/']).next().unwrap_or(p))
        .unwrap_or_default();
    rsx! {article{class:"task-row",aria_label:title.clone(),
        div{class:"task-row-title",strong{"{title}"}span{if running{"{percentage}"}else{{crate::i18n::t(status)}}}}
        if progress.merging && task.total>0 {
            p{class:"task-muted",{crate::i18n::tr("Clustering: {0}% ({1}/{2})", &[("0", format!("{:}", percent(task.processed,task.total))), ("1", format!("{:}", task.processed)), ("2", format!("{:}", task.total))])}}
            LinearProgress{label:crate::i18n::tr("{0}: clustering", &[("0", title.clone())]),value:Some(percent(task.processed,task.total))}
        }
        LinearProgress{label:if progress.merging{crate::i18n::tr("{0}: merging", &[("0", title.clone())])}else{crate::i18n::tr("{0}: progress", &[("0", title.clone())])},value:(!progress.indeterminate).then_some(progress.percent)}
        p{class:"task-muted",
            if progress.merging{{crate::i18n::tr("Merging: {0} ({1}/{2})", &[("0", percentage.to_string()), ("1", format!("{:}", progress.processed)), ("2", total.to_string())])} if let Some(queue)=task.merge_pending{{crate::i18n::tr(" · Queue {0}", &[("0", format!("{:}", queue))])}}}
            else{{crate::i18n::tr("{0}/{1} processed", &[("0", format!("{:}", progress.processed)), ("1", total.to_string())])}}
        }
        if running{p{class:"task-muted task-current",title:task.current_item.clone(),
            if let Some(step)=task.current_step.as_deref(){"{step_label(step)}"}else if progress.indeterminate{{crate::i18n::t("Working…")}}
            if !current.is_empty(){" — {current}"}
        }}
        if task.failure_count.unwrap_or(0)>0 {div{class:"task-failure-count",span{{crate::i18n::tr("{0} failed", &[("0", format!("{:}", task.failure_count.unwrap_or(0)))])}}Button{variant:ButtonVariant::Quiet,onclick:move |_|onfailures.call(failures_id.clone()),{crate::i18n::t("View failures")}}}}
        if task.status == TaskStatus::Pausing {p{class:"task-muted",role:"status",{crate::i18n::t("Finishing the current file before pausing…")}}}
        if task.status == TaskStatus::Paused {p{class:"task-muted",{crate::i18n::t("Progress saved. Resume to continue the remaining files.")}}}
        if resumable && matches!(task.status,TaskStatus::Running|TaskStatus::Pending){Button{variant:ButtonVariant::Secondary,disabled:busy,onclick:move |_|onpause.call(pause_id.clone()),{crate::i18n::t("Pause")}}}
        if resumable && task.status == TaskStatus::Paused {Button{disabled:busy || resume_blocked,onclick:move |_|onresume.call(resume_id.clone()),{crate::i18n::t("Resume")}}}
        if matches!(task.status,TaskStatus::Running|TaskStatus::Pending|TaskStatus::Pausing|TaskStatus::Paused){Button{variant:ButtonVariant::Quiet,disabled:busy,onclick:move |_|oncancel.call(cancel_id.clone()),{crate::i18n::t("Cancel")}}}
    }}
}

#[cfg(target_arch = "wasm32")]
fn load_seen_scan() -> Option<String> {
    web_sys::window()?
        .session_storage()
        .ok()??
        .get_item(SEEN_SCAN)
        .ok()?
}
#[cfg(not(target_arch = "wasm32"))]
fn load_seen_scan() -> Option<String> {
    let _ = SEEN_SCAN;
    None
}
#[cfg(target_arch = "wasm32")]
fn save_seen_scan(id: &str) {
    if let Some(storage) = web_sys::window().and_then(|w| w.session_storage().ok().flatten()) {
        let _ = storage.set_item(SEEN_SCAN, id);
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn save_seen_scan(_: &str) {}
