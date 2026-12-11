fn main() {
    // Assets live under /static, while bookmarked page routes live at /.
    // An explicit empty prefix overrides dx's asset base in WebHistory.
    dioxus::LaunchBuilder::new()
        .with_cfg(dioxus::web::Config::new().history(omoide_web::history::browser_history()))
        .launch(omoide_web::App);
}
