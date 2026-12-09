fn main() {
    // Assets live under /static, while bookmarked page routes live at /.
    // An explicit empty prefix overrides dx's asset base in WebHistory.
    let history = dioxus::web::WebHistory::new(Some(String::new()), false);
    dioxus::LaunchBuilder::new()
        .with_cfg(dioxus::web::Config::new().history(std::rc::Rc::new(history)))
        .launch(omoide_web::App);
}
