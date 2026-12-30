use alttab_rs::config::Config;
use alttab_rs::macos::ax_observer::AxObserverManager;
use alttab_rs::macos::ffi::PrivateApis;
use alttab_rs::macos::permissions::check_permissions;
use alttab_rs::macos::windows::{
    discover_windows, discover_windows_snapshot, frontmost_app_pid, query_space_topology,
    AxWindowCache,
};
use alttab_rs::state::{SLS_ATTR_ORDERED, SLS_TAG_MINIMIZED, SLS_TAG_STANDARD_MASK};
use std::sync::{mpsc, Arc};

#[test]
fn private_skylight_and_hiservices_symbols_resolve() {
    let report = PrivateApis::get().symbol_report();
    println!("Symbol report: {report:#?}");
    assert_eq!(report.len(), 17, "expected all 17 tracked symbols");
    for (name, present) in &report {
        assert!(*present, "Expected private symbol `{name}` to resolve on macOS");
    }
}

#[test]
fn cgs_main_connection_id_is_non_zero() {
    let conn_fn = PrivateApis::get()
        .cgs_main_connection_id
        .expect("CGSMainConnectionID must resolve");
    let cid = unsafe { conn_fn() };
    println!("CGSMainConnectionID = {cid}");
    assert_ne!(cid, 0, "Expected non-zero WindowServer connection ID");
}

#[test]
fn space_topology_reports_at_least_one_space() {
    let topology = query_space_topology();
    println!("Space topology: {topology:#?}");
    assert!(
        topology.total_spaces >= 1,
        "Expected at least 1 managed Space"
    );
    assert!(
        !topology.current_spaces.is_empty(),
        "Expected at least 1 active Space"
    );
}

#[test]
fn discover_windows_runs_cleanly_and_excludes_self() {
    let own_pid = std::process::id() as i32;
    let cfg = Config::default();
    let ax_cache = AxWindowCache::new();
    let perms = check_permissions(false);
    println!("Permissions: {perms:#?}");
    let windows = discover_windows(&ax_cache, own_pid, &cfg);
    println!("Discovered {} switchable windows", windows.len());
    for w in &windows {
        assert_ne!(w.pid, own_pid, "Own PID must be filtered out");
        assert_ne!(w.id, 0, "Window ID must be non-zero");
        if w.has_sls_info {
            assert_eq!(w.parent_id, 0, "Child window {} should be filtered out", w.id);
            let is_ordered = (w.sls_attrs & SLS_ATTR_ORDERED) != 0;
            let is_standard = (w.sls_tags & SLS_TAG_STANDARD_MASK) != 0;
            let is_min_tag = (w.sls_tags & SLS_TAG_MINIMIZED) != 0;
            assert!(
                is_ordered || ((w.is_minimized || is_min_tag || w.is_hidden) && is_standard),
                "Ghost/ordered-out window {} should be filtered out (attrs=0x{:x}, tags=0x{:x})",
                w.id,
                w.sls_attrs,
                w.sls_tags
            );
        }
        println!(
            "  wid={} pid={} z={} space={:?} cur={} min={} attrs=0x{:x} tags=0x{:x} {} — {}",
            w.id,
            w.pid,
            w.z_order,
            w.space_label,
            w.is_on_current_space,
            w.is_minimized,
            w.sls_attrs,
            w.sls_tags,
            w.app_name,
            w.title
        );
    }
}

#[test]
fn ax_observer_manager_spawns_syncs_and_drops_cleanly() {
    let own_pid = std::process::id() as i32;
    let cfg = Config::default();
    let ax_cache = AxWindowCache::new();
    let snapshot = discover_windows_snapshot(&ax_cache, own_pid, &cfg);
    println!(
        "Regular PIDs: {:?}, frontmost: {:?}",
        snapshot.regular_pids,
        frontmost_app_pid()
    );

    let (tx, _rx) = mpsc::channel();
    let mgr = AxObserverManager::spawn(own_pid, cfg.ax_timeout_secs, tx, Arc::new(|| {}))
        .expect("AxObserverManager should spawn cleanly");
    mgr.sync_pids(&snapshot.regular_pids);
    if let Some(&first_pid) = snapshot.regular_pids.first() {
        mgr.detach_pid(first_pid);
        mgr.attach_pid(first_pid);
    }
    mgr.set_timeout(0.2);
    drop(mgr);
}
