use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn headless_autostart_exits_without_launching_the_widget() {
    let home = tempfile::tempdir().unwrap();
    let widget = home
        .path()
        .join(".local/share/bosn/widget")
        .join(env!("CARGO_PKG_VERSION"))
        .join("bosn-widget");
    std::fs::create_dir_all(widget.parent().unwrap()).unwrap();
    std::fs::write(&widget, "#!/bin/sh\nexit 42\n").unwrap();
    std::fs::set_permissions(&widget, std::fs::Permissions::from_mode(0o700)).unwrap();

    let status = Command::new(env!("CARGO_BIN_EXE_bosn"))
        .args(["widget", "--autostart", "--state-dir"])
        .arg(home.path().join("state"))
        .env("HOME", home.path())
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
}
