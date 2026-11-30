use shamar::{
    Browser, Config, MAX_PROFILES, PROFILE_ROOT, Profile, parse_config, valid_id,
    valid_profile_directory, valid_profile_name, validate_config,
};

fn profile(id: &str) -> Profile {
    Profile {
        id: id.to_owned(),
        name: "Work".to_owned(),
        pam_user: format!("shamar-{id}"),
        desktop_uid: 1000,
        browser: Browser::ChromiumSnap,
        data_dir: format!("{PROFILE_ROOT}/{id}/data"),
        profile_dir: "Default".to_owned(),
    }
}

#[test]
fn profile_ids_accept_only_safe_lowercase_names() {
    assert!(valid_id("work-1"));
    assert!(valid_id("a"));
    assert!(valid_id(&format!("a{}", "b".repeat(23))));

    for invalid in [
        "",
        "Work",
        "1work",
        "-work",
        "work_name",
        "wörk",
        "work/one",
    ] {
        assert!(!valid_id(invalid), "unexpectedly accepted {invalid:?}");
    }
    assert!(!valid_id(&format!("a{}", "b".repeat(24))));
}

#[test]
fn chromium_folder_names_cannot_escape_the_profile_folder() {
    assert!(valid_profile_directory("Profile 1"));
    assert!(valid_profile_directory(&"a".repeat(64)));

    for invalid in [
        "",
        ".",
        "..",
        "Default/Other",
        "Default\\Other",
        "a\0b",
        "a:b",
        "プロファイル",
    ] {
        assert!(
            !valid_profile_directory(invalid),
            "unexpectedly accepted {invalid:?}"
        );
    }
    assert!(!valid_profile_directory(&"a".repeat(65)));
}

#[test]
fn profile_names_use_character_limits_and_reject_controls() {
    assert!(valid_profile_name("Work"));
    assert!(valid_profile_name(&"界".repeat(80)));
    assert!(!valid_profile_name(""));
    assert!(!valid_profile_name("   "));
    assert!(!valid_profile_name(&"界".repeat(81)));
    assert!(!valid_profile_name("Work\nOther"));
}

#[test]
fn valid_profile_configuration_is_accepted() {
    let config = Config {
        profiles: vec![profile("work")],
    };
    assert!(validate_config(&config).is_ok());
}

#[test]
fn browser_choices_have_stable_cli_names_and_storage_paths() {
    assert_eq!(Browser::from_cli_name("snap"), Some(Browser::ChromiumSnap));
    assert_eq!(
        Browser::from_cli_name("flatpak"),
        Some(Browser::ChromiumFlatpak)
    );
    assert_eq!(
        Browser::from_cli_name("chrome"),
        Some(Browser::GoogleChromeDeb)
    );
    assert_eq!(Browser::from_cli_name("anything"), None);
    assert_eq!(
        Browser::ChromiumFlatpak.data_dir("work"),
        "/var/lib/shamar/profiles/work/data"
    );
    assert_eq!(
        Browser::GoogleChromeDeb.data_dir("work"),
        "/var/lib/shamar/profiles/work/data"
    );
}

#[test]
fn old_profile_settings_default_to_the_chromium_snap() {
    let old_config = format!(
        r#"{{"profiles":[{{"id":"work","name":"Work","pam_user":"shamar-work","desktop_uid":1000,"data_dir":"{PROFILE_ROOT}/work/data","profile_dir":"Default"}}]}}"#
    );

    let parsed = parse_config(&old_config).expect("read settings written before browser choice");

    assert_eq!(parsed.profiles[0].browser, Browser::ChromiumSnap);
}

#[test]
fn data_paths_must_match_the_selected_browser_storage_root() {
    let mut profile = profile("work");
    profile.browser = Browser::ChromiumFlatpak;
    profile.data_dir = Browser::ChromiumFlatpak.data_dir("work");
    assert!(
        validate_config(&Config {
            profiles: vec![profile.clone()],
        })
        .is_ok()
    );

    profile.data_dir = format!("{PROFILE_ROOT}/work/data");
    assert!(
        validate_config(&Config {
            profiles: vec![profile],
        })
        .is_err()
    );
}

#[test]
fn duplicate_or_invalid_profile_ids_are_rejected() {
    let duplicate = Config {
        profiles: vec![profile("work"), profile("work")],
    };
    assert!(validate_config(&duplicate).is_err());

    let invalid = Config {
        profiles: vec![profile("../outside")],
    };
    assert!(validate_config(&invalid).is_err());
}

#[test]
fn profile_limit_accepts_exactly_sixty_four_profiles() {
    let config = Config {
        profiles: (0..MAX_PROFILES)
            .map(|index| profile(&format!("p{index:02}")))
            .collect(),
    };
    assert!(validate_config(&config).is_ok());

    let config = Config {
        profiles: (0..=MAX_PROFILES)
            .map(|index| profile(&format!("p{index:02}")))
            .collect(),
    };
    assert!(validate_config(&config).is_err());
}

#[test]
fn invalid_profile_metadata_is_rejected() {
    let mut invalid = profile("work");
    invalid.name = "   ".to_owned();
    assert!(
        validate_config(&Config {
            profiles: vec![invalid],
        })
        .is_err()
    );

    let mut invalid = profile("work");
    invalid.name = "Work\nOther".to_owned();
    assert!(
        validate_config(&Config {
            profiles: vec![invalid],
        })
        .is_err()
    );

    let mut invalid = profile("work");
    invalid.pam_user = "other-user".to_owned();
    assert!(
        validate_config(&Config {
            profiles: vec![invalid],
        })
        .is_err()
    );

    let mut invalid = profile("work");
    invalid.desktop_uid = 0;
    assert!(
        validate_config(&Config {
            profiles: vec![invalid],
        })
        .is_err()
    );

    let mut invalid = profile("work");
    invalid.data_dir = format!("{PROFILE_ROOT}/../outside");
    assert!(
        validate_config(&Config {
            profiles: vec![invalid],
        })
        .is_err()
    );

    let mut invalid = profile("work");
    invalid.profile_dir = "../outside".to_owned();
    assert!(
        validate_config(&Config {
            profiles: vec![invalid],
        })
        .is_err()
    );
}

#[test]
fn config_parser_checks_json_size_shape_and_profile_rules() {
    let valid = serde_json::to_string(&Config {
        profiles: vec![profile("work")],
    })
    .unwrap();
    assert_eq!(parse_config(&valid).unwrap().profiles[0], profile("work"));
    assert!(parse_config("not json").is_err());
    assert!(parse_config(&" ".repeat(128 * 1024 + 1)).is_err());
    assert!(parse_config(r#"{"profiles":[],"extra":true}"#).is_err());
    assert!(parse_config(r#"{"profiles":[{"id":"work"}]}"#).is_err());
}
