//! Windows のデスクトップ通知（トースト）

pub fn show(title: String, body: String) {
    std::thread::Builder::new()
        .name("toast".into())
        .spawn(move || {
            let result = notify_rust::Notification::new()
                .appname("CC-OshiAlerm")
                .summary(&title)
                .body(&body)
                .show();
            if let Err(e) = result {
                log::warn!("failed to show notification: {e}");
            }
        })
        .ok();
}
