// The page's commands, listed once. build.rs grants each one to the main
// window, and window.rs registers each handler from this list.
macro_rules! app_commands {
    ($apply:ident) => {
        $apply![
            core,
            bootstrap,
            ready,
            set_status,
            menu_bar_shown,
            set_menu_bar_shown,
            set_task_titles,
            set_split,
            open_url,
            open_path,
            allow_preview,
            copy_text,
            hide_window,
            show_window,
            end_quit,
            pick_folder,
            pick_files,
            show_menu,
            notify,
            notifications_seen,
            paste_attachments,
            paste_text,
            discard_pasted,
            open_browser,
            defaults_get,
            defaults_set,
            open_privacy_settings,
            update_status,
            check_update,
            install_update,
            log
        ]
    };
}
