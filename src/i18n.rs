//! Lightweight static localization (English default, optional French).
//! Zero heap allocations: every string lives in static read-only memory.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Fr,
}

impl Lang {
    pub fn from_setting(v: u32) -> Self {
        match v {
            1 => Lang::Fr,
            _ => Lang::En,
        }
    }

    pub fn to_setting(self) -> u32 {
        match self {
            Lang::En => 0,
            Lang::Fr => 1,
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Lang::En => Lang::Fr,
            Lang::Fr => Lang::En,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "EN",
            Lang::Fr => "FR",
        }
    }
}

pub struct Strings {
    // Tray tooltip & states
    pub reading: &'static str,
    pub no_device: &'static str,
    pub not_responding: &'static str,
    pub stale_asleep: &'static str,
    pub charging: &'static str,
    pub wireless: &'static str,
    pub low_battery: &'static str,
    pub asleep_badge: &'static str,
    pub wired_badge: &'static str,
    pub dongle_badge: &'static str,
    pub offline_badge: &'static str,

    // Flyout
    pub polling_rate: &'static str,
    pub max_hint_prefix: &'static str,
    pub no_rate_info: &'static str,
    pub auto_switch: &'static str,
    pub auto_no_rules: &'static str,
    pub configure_link: &'static str,
    pub auto_paused: &'static str,
    pub auto_desktop: &'static str,
    pub auto_active_prefix: &'static str,
    pub tray_shows: &'static str,
    pub show_battery: &'static str,
    pub show_rate: &'static str,
    pub show_both: &'static str,
    pub battery_bar: &'static str,
    pub bar_hidden: &'static str,
    pub bar_above: &'static str,
    pub bar_below: &'static str,
    pub start_with_windows: &'static str,
    pub exit: &'static str,
    pub edit_ini: &'static str,
    pub reload_ini: &'static str,

    // Settings window
    pub settings_title: &'static str,
    pub tab_general: &'static str,
    pub tab_apps: &'static str,
    pub tab_detect: &'static str,
    pub tab_hotkeys: &'static str,
    pub sec_auto_rates: &'static str,
    pub desktop_rate: &'static str,
    pub desktop_rate_desc: &'static str,
    pub other_games_rate: &'static str,
    pub other_games_desc: &'static str,
    pub keep_as_is: &'static str,
    pub off_label: &'static str,
    pub sec_behavior: &'static str,
    pub enforce_label: &'static str,
    pub enforce_desc: &'static str,
    pub pause_label: &'static str,
    pub pause_desc: &'static str,
    pub sound_label: &'static str,
    pub sound_off: &'static str,
    pub sound_beep: &'static str,
    pub sound_voice: &'static str,
    pub sound_auto: &'static str,
    pub language_label: &'static str,

    // Apps tab
    pub app_placeholder: &'static str,
    pub pick_running: &'static str,
    pub no_running_apps: &'static str,
    pub never_a_game: &'static str,
    pub add_update: &'static str,
    pub apps_hint: &'static str,
    pub apps_empty: &'static str,

    // Detection tab
    pub sec_sources: &'static str,
    pub src_builtin: &'static str,
    pub src_epic: &'static str,
    pub src_launcher: &'static str,
    pub custom_folders: &'static str,
    pub ignored_folders: &'static str,
    pub add_folder: &'static str,
    pub folders_empty: &'static str,
    pub pick_folder_title: &'static str,

    // Hotkeys tab
    pub press_keys: &'static str,
    pub click_to_bind: &'static str,
    pub hotkeys_hint: &'static str,
    pub hotkeys_empty: &'static str,
    pub act_not_used: &'static str,
    pub act_set_prefix: &'static str,
    pub act_up: &'static str,
    pub act_down: &'static str,
    pub act_toggle_prefix: &'static str,
    pub act_auto: &'static str,

    // Footer & messages
    pub unsaved_changes: &'static str,
    pub all_saved: &'static str,
    pub save_apply: &'static str,
    pub cancel: &'static str,
    pub err_choose_action: &'static str,
    pub err_press_keys: &'static str,
    pub err_unsupported_key: &'static str,
    pub err_write_ini: &'static str,
}

static EN: Strings = Strings {
    reading: "mousebatt — reading…",
    no_device: "No supported mouse found",
    not_responding: "not responding (asleep?)",
    stale_asleep: "stale, mouse not responding",
    charging: "Charging",
    wireless: "Wireless",
    low_battery: "Low battery",
    asleep_badge: "Asleep",
    wired_badge: "Wired",
    dongle_badge: "Wireless",
    offline_badge: "Offline",

    polling_rate: "Polling rate",
    max_hint_prefix: "Max",
    no_rate_info: "Unavailable",
    auto_switch: "Auto-switch",
    auto_no_rules: "No per-game rules configured",
    configure_link: "Configure",
    auto_paused: "Paused (manual override)",
    auto_desktop: "Desktop",
    auto_active_prefix: "Active:",
    tray_shows: "Tray shows",
    show_battery: "Battery",
    show_rate: "Rate",
    show_both: "Both",
    battery_bar: "Battery bar",
    bar_hidden: "Hidden",
    bar_above: "Top",
    bar_below: "Bottom",
    start_with_windows: "Start with Windows",
    exit: "Exit",
    edit_ini: "Edit mousebatt.ini…",
    reload_ini: "Reload mousebatt.ini",

    settings_title: "mousebatt settings",
    tab_general: "General & Rates",
    tab_apps: "Apps & Games",
    tab_detect: "Game Detection",
    tab_hotkeys: "Hotkeys",
    sec_auto_rates: "Automatic polling rates",
    desktop_rate: "Desktop (no game running)",
    desktop_rate_desc: "Applied when no game is active",
    other_games_rate: "Other detected games",
    other_games_desc: "Games not listed in Apps & Games",
    keep_as_is: "Keep",
    off_label: "Off",
    sec_behavior: "Behavior & Audio",
    enforce_label: "Enforce rate if changed externally",
    enforce_desc: "Re-applies the wanted rate on periodic checks",
    pause_label: "Pause battery reads during games",
    pause_desc: "Nothing touches the mouse while playing",
    sound_label: "Confirmation sound",
    sound_off: "Off",
    sound_beep: "Beep",
    sound_voice: "Voice",
    sound_auto: "On auto-switch too",
    language_label: "Interface language",

    app_placeholder: "game.exe",
    pick_running: "Running",
    no_running_apps: "No visible apps found",
    never_a_game: "Never a game",
    add_update: "Add / Update",
    apps_hint: "Pick a running app or type an .exe name. 'Never a game' excludes overlays or wallpapers.",
    apps_empty: "No program rules yet. Add a game or exception above.",

    sec_sources: "Automatic game sources",
    src_builtin: "Usual game folders (Steam, Epic, GOG, Xbox, Riot, Ubisoft, EA)",
    src_epic: "Epic Games Launcher installed library",
    src_launcher: "Programs started by a launcher (Playnite, Steam, Battle.net…)",
    custom_folders: "Your game folders",
    ignored_folders: "Excluded folders",
    add_folder: "+ Add folder",
    folders_empty: "None",
    pick_folder_title: "Choose a folder",

    press_keys: "Press keys… (Esc cancels)",
    click_to_bind: "Click to set shortcut",
    hotkeys_hint: "Pick an action, click the shortcut box and press your key combination.",
    hotkeys_empty: "No hotkeys configured yet.",
    act_not_used: "(choose action)",
    act_set_prefix: "Set",
    act_up: "Step up one rate",
    act_down: "Step down one rate",
    act_toggle_prefix: "Toggle",
    act_auto: "Apply automatic rate now",

    unsaved_changes: "Unsaved changes",
    all_saved: "Config: mousebatt.ini",
    save_apply: "Save & Apply",
    cancel: "Cancel",
    err_choose_action: "Choose what the hotkey should do.",
    err_press_keys: "Click the shortcut box and press a key combination.",
    err_unsupported_key: "That key combination is not supported (requires Ctrl, Alt, Shift or Win).",
    err_write_ini: "mousebatt.ini could not be written:",
};

static FR: Strings = Strings {
    reading: "mousebatt — lecture…",
    no_device: "Aucune souris compatible détectée",
    not_responding: "ne répond pas (en veille ?)",
    stale_asleep: "dernière valeur, souris en veille",
    charging: "En charge",
    wireless: "Sans fil",
    low_battery: "Batterie faible",
    asleep_badge: "En veille",
    wired_badge: "Câblé",
    dongle_badge: "Sans fil",
    offline_badge: "Hors ligne",

    polling_rate: "Fréquence (Polling rate)",
    max_hint_prefix: "Max",
    no_rate_info: "Indisponible",
    auto_switch: "Auto-switch",
    auto_no_rules: "Aucune règle de jeu configurée",
    configure_link: "Configurer",
    auto_paused: "En pause (contrôle manuel)",
    auto_desktop: "Bureau",
    auto_active_prefix: "Actif :",
    tray_shows: "Icône tray",
    show_battery: "Batterie",
    show_rate: "Hz",
    show_both: "Les 2",
    battery_bar: "Jauge pile",
    bar_hidden: "Masquée",
    bar_above: "Haut",
    bar_below: "Bas",
    start_with_windows: "Lancer avec Windows",
    exit: "Quitter",
    edit_ini: "Éditer mousebatt.ini…",
    reload_ini: "Recharger mousebatt.ini",

    settings_title: "Paramètres mousebatt",
    tab_general: "Général & Hz",
    tab_apps: "Jeux & Apps",
    tab_detect: "Détection jeux",
    tab_hotkeys: "Raccourcis",
    sec_auto_rates: "Fréquences automatiques",
    desktop_rate: "Bureau (aucun jeu)",
    desktop_rate_desc: "Appliquée quand aucun jeu ne tourne",
    other_games_rate: "Autres jeux détectés",
    other_games_desc: "Jeux absents de la liste ci-contre",
    keep_as_is: "Garder",
    off_label: "Désactivé",
    sec_behavior: "Comportement & Audio",
    enforce_label: "Maintenir la fréquence (enforce)",
    enforce_desc: "Réapplique la fréquence si un autre outil la modifie",
    pause_label: "Mettre en pause les lectures en jeu",
    pause_desc: "Ne lit pas la batterie pendant une partie",
    sound_label: "Son de confirmation",
    sound_off: "Désactivé",
    sound_beep: "Bip",
    sound_voice: "Voix",
    sound_auto: "Aussi en mode auto",
    language_label: "Langue de l'interface",

    app_placeholder: "jeu.exe",
    pick_running: "Ouverts",
    no_running_apps: "Aucune fenêtre détectée",
    never_a_game: "Jamais un jeu",
    add_update: "Ajouter / MàJ",
    apps_hint: "Choisissez une app ouverte ou tapez un .exe. « Jamais un jeu » exclut overlays et fonds d'écran.",
    apps_empty: "Aucune règle d'application. Ajoutez un jeu ou une exception ci-dessus.",

    sec_sources: "Sources de détection automatique",
    src_builtin: "Dossiers habituels (Steam, Epic, GOG, Xbox, Riot, Ubisoft, EA)",
    src_epic: "Bibliothèque Epic Games Launcher",
    src_launcher: "Jeux lancés via un launcher (Playnite, Steam, Battle.net…)",
    custom_folders: "Mes dossiers de jeux",
    ignored_folders: "Dossiers exclus",
    add_folder: "+ Ajouter dossier",
    folders_empty: "Aucun",
    pick_folder_title: "Choisir un dossier",

    press_keys: "Pressez les touches… (Échap annule)",
    click_to_bind: "Cliquer pour définir",
    hotkeys_hint: "Choisissez une action, cliquez sur la zone de raccourci et pressez vos touches.",
    hotkeys_empty: "Aucun raccourci configuré.",
    act_not_used: "(choisir une action)",
    act_set_prefix: "Définir",
    act_up: "Monter d'un cran",
    act_down: "Descendre d'un cran",
    act_toggle_prefix: "Basculer",
    act_auto: "Appliquer le mode auto",

    unsaved_changes: "Modifications non enregistrées",
    all_saved: "Fichier : mousebatt.ini",
    save_apply: "Enregistrer",
    cancel: "Annuler",
    err_choose_action: "Choisissez l'action du raccourci.",
    err_press_keys: "Cliquez dans la zone de raccourci et pressez une combinaison.",
    err_unsupported_key: "Combinaison non supportée (Ctrl, Alt, Shift ou Win requis).",
    err_write_ini: "Impossible d'écrire mousebatt.ini :",
};

pub fn strings(lang: Lang) -> &'static Strings {
    match lang {
        Lang::En => &EN,
        Lang::Fr => &FR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_round_trips() {
        assert_eq!(Lang::from_setting(Lang::En.to_setting()), Lang::En);
        assert_eq!(Lang::from_setting(Lang::Fr.to_setting()), Lang::Fr);
        assert_eq!(Lang::from_setting(99), Lang::En);
        assert_eq!(Lang::En.toggle(), Lang::Fr);
        assert_eq!(Lang::Fr.toggle(), Lang::En);
    }

    #[test]
    fn all_strings_populated() {
        for lang in [Lang::En, Lang::Fr] {
            let s = strings(lang);
            assert!(!s.settings_title.is_empty());
            assert!(!s.polling_rate.is_empty());
            assert!(!s.save_apply.is_empty());
        }
    }
}
