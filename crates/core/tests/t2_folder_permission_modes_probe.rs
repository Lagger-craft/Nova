use gentle_core::gentle_state::{FolderDefaultError, FolderPermissionModes, PermissionMode};

#[test]
fn t2_folder_default_precedence_validation_and_hardening() {
    use PermissionMode::{Auto, Normal, SuperYolo, Yolo};
    let mut modes = FolderPermissionModes::new();
    assert_eq!(modes.resolve("/Projects", Some(Auto)), Auto);
    assert_eq!(modes.resolve("/Projects", None), Normal);
    modes.set("/Projects", SuperYolo).unwrap();
    assert_eq!(modes.resolve("/Projects", Some(Auto)), SuperYolo);
    assert_eq!(modes.resolve("/Projects/repo", Some(Auto)), Auto);
    assert_eq!(modes.resolve("/", Some(Yolo)), Yolo);
    assert_eq!(modes.set("", Yolo), Err(FolderDefaultError::EmptyFolder));
    assert_eq!(
        modes.set(" \t\n ", Yolo),
        Err(FolderDefaultError::EmptyFolder)
    );
    assert_eq!(modes.len(), 1);
    let loaded = FolderPermissionModes::from_entries([
        ("/dup".into(), "yolo".into()),
        ("/dup".into(), "auto".into()),
        ("/upper".into(), "YOLO".into()),
        ("/bad".into(), "superyolo".into()),
        ("/blank".into(), "normal".into()),
        ("   ".into(), "normal".into()),
    ]);
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded.get("/dup"), Some(Auto));
    assert_eq!(loaded.get("/upper"), None);
    assert_eq!(loaded.get("/bad"), None);
    assert_eq!(loaded.get("/blank"), Some(Normal));
    let mut loaded = loaded;
    loaded.remove("/dup");
    assert_eq!(loaded.resolve("/dup", Some(Yolo)), Yolo);
    assert_eq!(loaded.resolve("/dup", None), Normal);
    let mut every = FolderPermissionModes::new();
    for mode in PermissionMode::ALL {
        every.set(&format!("/{}", mode.id()), mode).unwrap();
    }
    let pairs: Vec<(String, String)> = every.entries().collect();
    assert_eq!(pairs.len(), PermissionMode::ALL.len());
    assert_eq!(FolderPermissionModes::from_entries(pairs), every);
}
