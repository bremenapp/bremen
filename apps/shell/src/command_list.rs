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
            open_preview,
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
            browser_place,
            browser_go,
            browser_point,
            browser_pause,
            browser_detach,
            browser_picture,
            defaults_get,
            defaults_set,
            open_privacy_settings,
            log
        ]
    };
}
