//! Game Center rule-based matchmaking.
use super::routes::{Field, Kind, Op, Route, attr, rel, route};

const RULE_SETS: &str = "gameCenterMatchmakingRuleSets";

const QUEUE_CREATE: &[Field] = &[
    attr("reference_name", "referenceName", Kind::Str, true),
    attr(
        "classic_matchmaking_bundle_ids",
        "classicMatchmakingBundleIds",
        Kind::Strings,
        false,
    ),
    rel("rule_set_id", "ruleSet", RULE_SETS, true),
    rel(
        "experiment_rule_set_id",
        "experimentRuleSet",
        RULE_SETS,
        false,
    ),
];
const QUEUE_UPDATE: &[Field] = &[
    attr(
        "classic_matchmaking_bundle_ids",
        "classicMatchmakingBundleIds",
        Kind::Strings,
        false,
    ),
    rel("rule_set_id", "ruleSet", RULE_SETS, false),
    rel(
        "experiment_rule_set_id",
        "experimentRuleSet",
        RULE_SETS,
        false,
    ),
];
const RULE_SET_CREATE: &[Field] = &[
    attr("reference_name", "referenceName", Kind::Str, true),
    attr(
        "rule_language_version",
        "ruleLanguageVersion",
        Kind::Int,
        true,
    ),
    attr("min_players", "minPlayers", Kind::Int, true),
    attr("max_players", "maxPlayers", Kind::Int, true),
];
const PLAYERS_UPDATE: &[Field] = &[
    attr("min_players", "minPlayers", Kind::Int, false),
    attr("max_players", "maxPlayers", Kind::Int, false),
];
const RULE_CREATE: &[Field] = &[
    rel("rule_set_id", "ruleSet", RULE_SETS, true),
    attr("reference_name", "referenceName", Kind::Str, true),
    attr("description", "description", Kind::Str, true),
    attr(
        "type",
        "type",
        Kind::Enum(&["COMPATIBLE", "DISTANCE", "MATCH", "TEAM"]),
        true,
    ),
    attr("expression", "expression", Kind::Str, true),
    attr("weight", "weight", Kind::Num, false),
];
const RULE_UPDATE: &[Field] = &[
    attr("description", "description", Kind::Str, false),
    attr("expression", "expression", Kind::Str, false),
    attr("weight", "weight", Kind::Num, false),
];
const TEAM_CREATE: &[Field] = &[
    rel("rule_set_id", "ruleSet", RULE_SETS, true),
    attr("reference_name", "referenceName", Kind::Str, true),
    attr("min_players", "minPlayers", Kind::Int, true),
    attr("max_players", "maxPlayers", Kind::Int, true),
];

pub const ROUTES: &[Route] = &[
    route(
        "list_game_center_matchmaking_queues",
        "List matchmaking queues",
        "/v1/gameCenterMatchmakingQueues",
        None,
        Op::List,
    ),
    route(
        "get_game_center_matchmaking_queue",
        "Get a matchmaking queue",
        "/v1/gameCenterMatchmakingQueues/{}",
        Some("queue_id"),
        Op::Get,
    ),
    route(
        "create_game_center_matchmaking_queue",
        "Create a matchmaking queue",
        "/v1/gameCenterMatchmakingQueues",
        None,
        Op::Create("gameCenterMatchmakingQueues", QUEUE_CREATE),
    ),
    route(
        "update_game_center_matchmaking_queue",
        "Update a matchmaking queue (affects live matchmaking)",
        "/v1/gameCenterMatchmakingQueues/{}",
        Some("queue_id"),
        Op::Update("gameCenterMatchmakingQueues", QUEUE_UPDATE),
    ),
    route(
        "delete_game_center_matchmaking_queue",
        "Delete a matchmaking queue",
        "/v1/gameCenterMatchmakingQueues/{}",
        Some("queue_id"),
        Op::Delete,
    ),
    route(
        "list_game_center_matchmaking_rule_sets",
        "List matchmaking rule sets",
        "/v1/gameCenterMatchmakingRuleSets",
        None,
        Op::List,
    ),
    route(
        "get_game_center_matchmaking_rule_set",
        "Get a matchmaking rule set",
        "/v1/gameCenterMatchmakingRuleSets/{}",
        Some("rule_set_id"),
        Op::Get,
    ),
    route(
        "create_game_center_matchmaking_rule_set",
        "Create a matchmaking rule set",
        "/v1/gameCenterMatchmakingRuleSets",
        None,
        Op::Create(RULE_SETS, RULE_SET_CREATE),
    ),
    route(
        "update_game_center_matchmaking_rule_set",
        "Update player limits of a matchmaking rule set",
        "/v1/gameCenterMatchmakingRuleSets/{}",
        Some("rule_set_id"),
        Op::Update(RULE_SETS, PLAYERS_UPDATE),
    ),
    route(
        "delete_game_center_matchmaking_rule_set",
        "Delete a matchmaking rule set",
        "/v1/gameCenterMatchmakingRuleSets/{}",
        Some("rule_set_id"),
        Op::Delete,
    ),
    route(
        "list_game_center_matchmaking_rules",
        "List rules of a matchmaking rule set",
        "/v1/gameCenterMatchmakingRuleSets/{}/rules",
        Some("rule_set_id"),
        Op::List,
    ),
    route(
        "create_game_center_matchmaking_rule",
        "Create a matchmaking rule",
        "/v1/gameCenterMatchmakingRules",
        None,
        Op::Create("gameCenterMatchmakingRules", RULE_CREATE),
    ),
    route(
        "update_game_center_matchmaking_rule",
        "Update a matchmaking rule",
        "/v1/gameCenterMatchmakingRules/{}",
        Some("rule_id"),
        Op::Update("gameCenterMatchmakingRules", RULE_UPDATE),
    ),
    route(
        "delete_game_center_matchmaking_rule",
        "Delete a matchmaking rule",
        "/v1/gameCenterMatchmakingRules/{}",
        Some("rule_id"),
        Op::Delete,
    ),
    route(
        "list_game_center_matchmaking_teams",
        "List teams of a matchmaking rule set",
        "/v1/gameCenterMatchmakingRuleSets/{}/teams",
        Some("rule_set_id"),
        Op::List,
    ),
    route(
        "create_game_center_matchmaking_team",
        "Create a matchmaking team",
        "/v1/gameCenterMatchmakingTeams",
        None,
        Op::Create("gameCenterMatchmakingTeams", TEAM_CREATE),
    ),
    route(
        "update_game_center_matchmaking_team",
        "Update player limits of a matchmaking team",
        "/v1/gameCenterMatchmakingTeams/{}",
        Some("team_id"),
        Op::Update("gameCenterMatchmakingTeams", PLAYERS_UPDATE),
    ),
    route(
        "delete_game_center_matchmaking_team",
        "Delete a matchmaking team",
        "/v1/gameCenterMatchmakingTeams/{}",
        Some("team_id"),
        Op::Delete,
    ),
];
