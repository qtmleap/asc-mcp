//! Game Center achievement/leaderboard versions, localizations and groups.
use super::routes::{Field, Kind, Op, Route, attr, rel, route};

const FORMATTERS: &[&str] = &[
    "INTEGER",
    "DECIMAL_POINT_1_PLACE",
    "DECIMAL_POINT_2_PLACE",
    "DECIMAL_POINT_3_PLACE",
    "ELAPSED_TIME_CENTISECOND",
    "ELAPSED_TIME_MINUTE",
    "ELAPSED_TIME_SECOND",
    "MONEY_POUND_DECIMAL",
    "MONEY_POUND",
    "MONEY_DOLLAR_DECIMAL",
    "MONEY_DOLLAR",
    "MONEY_EURO_DECIMAL",
    "MONEY_EURO",
    "MONEY_FRANC_DECIMAL",
    "MONEY_FRANC",
    "MONEY_KRONER_DECIMAL",
    "MONEY_KRONER",
    "MONEY_YEN",
];

const ACHIEVEMENT_CREATE: &[Field] = &[
    rel(
        "version_id",
        "version",
        "gameCenterAchievementVersions",
        true,
    ),
    attr("locale", "locale", Kind::Str, true),
    attr("name", "name", Kind::Str, true),
    attr(
        "before_earned_description",
        "beforeEarnedDescription",
        Kind::Str,
        true,
    ),
    attr(
        "after_earned_description",
        "afterEarnedDescription",
        Kind::Str,
        true,
    ),
];
const ACHIEVEMENT_UPDATE: &[Field] = &[
    attr("name", "name", Kind::Str, false),
    attr(
        "before_earned_description",
        "beforeEarnedDescription",
        Kind::Str,
        false,
    ),
    attr(
        "after_earned_description",
        "afterEarnedDescription",
        Kind::Str,
        false,
    ),
];
const LEADERBOARD_CREATE: &[Field] = &[
    rel(
        "version_id",
        "version",
        "gameCenterLeaderboardVersions",
        true,
    ),
    attr("locale", "locale", Kind::Str, true),
    attr("name", "name", Kind::Str, true),
    attr("description", "description", Kind::Str, false),
    attr(
        "formatter_override",
        "formatterOverride",
        Kind::Enum(FORMATTERS),
        false,
    ),
    attr("formatter_suffix", "formatterSuffix", Kind::Str, false),
    attr(
        "formatter_suffix_singular",
        "formatterSuffixSingular",
        Kind::Str,
        false,
    ),
];
const LEADERBOARD_UPDATE: &[Field] = &[
    attr("name", "name", Kind::Str, false),
    attr("description", "description", Kind::Str, false),
    attr(
        "formatter_override",
        "formatterOverride",
        Kind::Enum(FORMATTERS),
        false,
    ),
    attr("formatter_suffix", "formatterSuffix", Kind::Str, false),
    attr(
        "formatter_suffix_singular",
        "formatterSuffixSingular",
        Kind::Str,
        false,
    ),
];
const GROUP: &[Field] = &[attr("reference_name", "referenceName", Kind::Str, true)];
const DETAIL_GROUP: &[Field] = &[rel("group_id", "gameCenterGroup", "gameCenterGroups", true)];

pub const ROUTES: &[Route] = &[
    route(
        "list_game_center_achievement_versions",
        "List versions of an achievement",
        "/v2/gameCenterAchievements/{}/versions",
        Some("achievement_id"),
        Op::List,
    ),
    route(
        "create_game_center_achievement_version",
        "Create a new editable achievement version",
        "/v2/gameCenterAchievementVersions",
        None,
        Op::Create(
            "gameCenterAchievementVersions",
            &[rel(
                "achievement_id",
                "achievement",
                "gameCenterAchievements",
                true,
            )],
        ),
    ),
    route(
        "list_game_center_leaderboard_versions",
        "List versions of a leaderboard",
        "/v2/gameCenterLeaderboards/{}/versions",
        Some("leaderboard_id"),
        Op::List,
    ),
    route(
        "create_game_center_leaderboard_version",
        "Create a new editable leaderboard version",
        "/v2/gameCenterLeaderboardVersions",
        None,
        Op::Create(
            "gameCenterLeaderboardVersions",
            &[rel(
                "leaderboard_id",
                "leaderboard",
                "gameCenterLeaderboards",
                true,
            )],
        ),
    ),
    route(
        "list_game_center_achievement_localizations",
        "List localizations of an achievement version",
        "/v2/gameCenterAchievementVersions/{}/localizations",
        Some("version_id"),
        Op::List,
    ),
    route(
        "create_game_center_achievement_localization",
        "Create an achievement localization",
        "/v2/gameCenterAchievementLocalizations",
        None,
        Op::Create("gameCenterAchievementLocalizations", ACHIEVEMENT_CREATE),
    ),
    route(
        "update_game_center_achievement_localization",
        "Update an achievement localization",
        "/v2/gameCenterAchievementLocalizations/{}",
        Some("localization_id"),
        Op::Update("gameCenterAchievementLocalizations", ACHIEVEMENT_UPDATE),
    ),
    route(
        "delete_game_center_achievement_localization",
        "Delete an achievement localization",
        "/v2/gameCenterAchievementLocalizations/{}",
        Some("localization_id"),
        Op::Delete,
    ),
    route(
        "list_game_center_leaderboard_localizations",
        "List localizations of a leaderboard version",
        "/v2/gameCenterLeaderboardVersions/{}/localizations",
        Some("version_id"),
        Op::List,
    ),
    route(
        "create_game_center_leaderboard_localization",
        "Create a leaderboard localization",
        "/v2/gameCenterLeaderboardLocalizations",
        None,
        Op::Create("gameCenterLeaderboardLocalizations", LEADERBOARD_CREATE),
    ),
    route(
        "update_game_center_leaderboard_localization",
        "Update a leaderboard localization",
        "/v2/gameCenterLeaderboardLocalizations/{}",
        Some("localization_id"),
        Op::Update("gameCenterLeaderboardLocalizations", LEADERBOARD_UPDATE),
    ),
    route(
        "delete_game_center_leaderboard_localization",
        "Delete a leaderboard localization",
        "/v2/gameCenterLeaderboardLocalizations/{}",
        Some("localization_id"),
        Op::Delete,
    ),
    route(
        "get_game_center_achievement_image",
        "Get the image of an achievement localization",
        "/v2/gameCenterAchievementLocalizations/{}/image",
        Some("localization_id"),
        Op::Get,
    ),
    route(
        "delete_game_center_achievement_image",
        "Delete an achievement image",
        "/v2/gameCenterAchievementImages/{}",
        Some("image_id"),
        Op::Delete,
    ),
    route(
        "get_game_center_leaderboard_image",
        "Get the image of a leaderboard localization",
        "/v2/gameCenterLeaderboardLocalizations/{}/image",
        Some("localization_id"),
        Op::Get,
    ),
    route(
        "delete_game_center_leaderboard_image",
        "Delete a leaderboard image",
        "/v2/gameCenterLeaderboardImages/{}",
        Some("image_id"),
        Op::Delete,
    ),
    route(
        "list_game_center_groups",
        "List Game Center groups",
        "/v1/gameCenterGroups",
        None,
        Op::List,
    ),
    route(
        "get_game_center_group",
        "Get a Game Center group",
        "/v1/gameCenterGroups/{}",
        Some("group_id"),
        Op::Get,
    ),
    route(
        "create_game_center_group",
        "Create a Game Center group",
        "/v1/gameCenterGroups",
        None,
        Op::Create("gameCenterGroups", GROUP),
    ),
    route(
        "update_game_center_group",
        "Rename a Game Center group",
        "/v1/gameCenterGroups/{}",
        Some("group_id"),
        Op::Update("gameCenterGroups", GROUP),
    ),
    route(
        "delete_game_center_group",
        "Delete a Game Center group",
        "/v1/gameCenterGroups/{}",
        Some("group_id"),
        Op::Delete,
    ),
    route(
        "set_game_center_detail_group",
        "Move an app's Game Center detail into a group (affects shared resources)",
        "/v1/gameCenterDetails/{}",
        Some("game_center_detail_id"),
        Op::Update("gameCenterDetails", DETAIL_GROUP),
    ),
];
