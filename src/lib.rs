//! 高级联机设置（mcwifipnp 的 NCLR/Horizon 移植版）。
//!
//! 在原生「世界选项」界面提供一个「高级联机设置…」入口，打开后按原版 mcwifipnp 的
//! 「多人游戏」页面还原：局域网开关、命令使用权限、端口号、最大允许玩家数、
//! 强制游戏模式、白名单，以及当前 NCLR wasm 接口暂不支持的正版验证 / UPnP / 获取 IP
//! （灰显并标注不可用，不伪造功能）。
//!
//! 局域网开关、端口、命令权限通过 `/publish <端口> <是否允许命令>` 与 `/unpublish`
//! 落到集成服务端；最大人数走 `server_set_max_players`；白名单由 `player_login`
//! 拦截实现；强制游戏模式在 `player_logged_in` 时把房主当前模式套给后加入玩家。
//!
//! 樱花穿透账号登录/运行 frpc 需要原生网络与进程权限，wasm 模组无法实现；
//! 远程联机请用 NCLR 自带「邀请好友联机」，或在局域网另一台设备上运行 SakuraFrp。

mod bridge;
mod client;

use std::sync::Mutex;

use bridge::{ClientRequest, ServerStatus};
use mod_api::{
    ClientHost, ClientLevelLoadEvent, ClientTickPostEvent, Flow, GameMode, Hooks, PlayerLoggedInEvent,
    PlayerLoginEvent, Registrar, RegistrationContext, ScreenCharTypedPreEvent,
    ScreenKeyPressedPreEvent, ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent,
    ScreenMouseDraggedPreEvent, ScreenRenderPostEvent, ServerHost, ServerStoppedEvent,
    ServerTickEvent, ServerTickPhase, Text,
};

pub const MOD_ID: &str = "mcwifipnp";
pub const DEFAULT_MAX_PLAYERS: u32 = 8;
pub const MAX_PLAYERS_LIMIT: u32 = 64;
pub const MIN_PORT: u16 = 1024;
pub const MAX_PORT: u16 = 65535;

struct Runtime {
    known: bool,
    desired_set: bool,
    desired_max: u32,
    last_max: Option<u32>,
    port: u16,
    allow_commands: bool,
    force_game_mode: bool,
    whitelist: bool,
    host_uuid: Option<u128>,
    forced_mode: Option<GameMode>,
}

static RUNTIME: Mutex<Runtime> = Mutex::new(Runtime {
    known: false,
    desired_set: false,
    desired_max: DEFAULT_MAX_PLAYERS,
    last_max: None,
    port: 25565,
    allow_commands: false,
    force_game_mode: false,
    whitelist: false,
    host_uuid: None,
    forced_mode: None,
});

/// 白名单里的玩家名（小写、去空白）。
static WHITELIST_NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[derive(Default)]
struct AdvancedLanMod;

fn reset_runtime() {
    *RUNTIME.lock().unwrap_or_else(|p| p.into_inner()) = Runtime {
        known: false,
        desired_set: false,
        desired_max: DEFAULT_MAX_PLAYERS,
        last_max: None,
        port: 25565,
        allow_commands: false,
        force_game_mode: false,
        whitelist: false,
        host_uuid: None,
        forced_mode: None,
    };
    WHITELIST_NAMES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
}

fn make_status(host: &mut dyn ServerHost, rt: &Runtime, ok: bool, text: impl Into<String>) -> ServerStatus {
    let current = host.server_max_players();
    let open = current.is_some();
    let max = current.unwrap_or(rt.desired_max);
    ServerStatus {
        ok: i32::from(ok),
        known: i32::from(rt.known),
        open: i32::from(open),
        port: if rt.known { rt.port as i32 } else { 0 },
        max_players: max as i32,
        allow_commands: i32::from(rt.allow_commands),
        force_game_mode: i32::from(rt.force_game_mode),
        whitelist: i32::from(rt.whitelist),
        text: text.into(),
    }
}

fn apply_desired_limit(host: &mut dyn ServerHost, rt: &mut Runtime) {
    let Some(current) = host.server_max_players() else {
        rt.last_max = None;
        return;
    };
    if !rt.desired_set {
        rt.last_max = Some(current);
        return;
    }
    if current != rt.desired_max {
        match host.server_set_max_players(rt.desired_max) {
            Ok(()) => rt.last_max = Some(rt.desired_max),
            Err(_) => rt.last_max = Some(current),
        }
    } else {
        rt.last_max = Some(current);
    }
}

fn run_cmd(host: &mut dyn ServerHost, line: &str) -> (bool, String) {
    let result = host.commands().run_command_with_output(line);
    let fb = result.feedback.join("；");
    (result.success, fb)
}

fn normalize_names(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c == '，' || c == ';' || c == '；' || c == '\n' || c == ' ' || c == '\t')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn publish(host: &mut dyn ServerHost, port: u16, allow_commands: bool) -> (bool, String) {
    let line = format!("publish {port} {}", if allow_commands { "true" } else { "false" });
    run_cmd(host, &line)
}

fn unpublish(host: &mut dyn ServerHost) -> (bool, String) {
    run_cmd(host, "unpublish")
}

fn process_request(host: &mut dyn ServerHost, rt: &mut Runtime, req: &ClientRequest) -> ServerStatus {
    match req.action {
        1 => {
            let open = host.server_max_players().is_some();
            let max = host.server_max_players().unwrap_or(rt.desired_max);
            let text = if open {
                if rt.known {
                    format!(
                        "当前：局域网已开放 · 端口 {} · 最多 {} 人 · 命令权限 {}",
                        rt.port,
                        max,
                        if rt.allow_commands { "开" } else { "关" }
                    )
                } else {
                    format!("当前：局域网已开放（由原生世界选项开启）· 最多 {max} 人")
                }
            } else if rt.known {
                format!("当前：局域网未开放（已保存端口 {}，最多 {} 人）", rt.port, rt.desired_max)
            } else {
                format!("当前：局域网未开放（最多 {} 人）", rt.desired_max)
            };
            make_status(host, rt, true, text)
        }
        2 => {
            let port_ok = req.port >= i32::from(MIN_PORT) && req.port <= i32::from(MAX_PORT);
            let max_ok = req.max_players >= 1 && req.max_players <= MAX_PLAYERS_LIMIT as i32;
            if !port_ok || !max_ok {
                return make_status(
                    host,
                    rt,
                    false,
                    "端口需在 1024–65535，最大玩家数需在 1–64 之间",
                );
            }
            let want_lan = req.lan != 0;
            let port = req.port as u16;
            let allow_commands = req.allow_commands != 0;
            let force = req.force_game_mode != 0;
            let whitelist = req.whitelist != 0;

            rt.desired_set = true;
            rt.desired_max = req.max_players as u32;
            rt.allow_commands = allow_commands;
            rt.force_game_mode = force;
            rt.whitelist = whitelist;
            let mut names = normalize_names(&req.whitelist_names);
            rt.host_uuid = req
                .host_uuid
                .trim()
                .parse::<u128>()
                .ok()
                .or_else(|| host.players().server_players().first().map(|p| p.uuid()));
            if whitelist {
                // 房主永远在白名单内。
                if let Some(host_name) = rt
                    .host_uuid
                    .and_then(|u| host.player(u))
                    .and_then(|p| p.name(host))
                {
                    let lower = host_name.to_ascii_lowercase();
                    if !names.iter().any(|n| *n == lower) {
                        names.push(lower);
                    }
                }
            }
            *WHITELIST_NAMES.lock().unwrap_or_else(|p| p.into_inner()) = names.clone();

            // 白名单开启后，把已在线的非白名单玩家踢出（与 /whitelist on 行为一致）。
            if whitelist {
                let host_uuid = rt.host_uuid;
                for player in host.players().server_players() {
                    if Some(player.uuid()) == host_uuid {
                        continue;
                    }
                    let allowed = player
                        .name(host)
                        .map(|n| names.iter().any(|x| *x == n.to_ascii_lowercase()))
                        .unwrap_or(false);
                    if !allowed {
                        let _ = player.disconnect(host, Text::literal("该服务器已启用白名单，你不在白名单中"));
                    }
                }
            }

            // 强制游戏模式：记录房主当前模式，套给后加入玩家和已在线的其他玩家。
            rt.forced_mode = None;
            if force {
                let target = rt
                    .host_uuid
                    .and_then(|u| host.player(u))
                    .or_else(|| host.players().server_players().first().copied());
                if let Some(host_player) = target {
                    if let Some(mode) = host_player.game_mode(host) {
                        rt.forced_mode = Some(mode);
                        let host_uuid = rt.host_uuid;
                        let players = host.players().server_players();
                        for player in players {
                            if Some(player.uuid()) != host_uuid {
                                player.set_game_mode(host, mode);
                            }
                        }
                    }
                }
            }

            let was_open = host.server_max_players().is_some();
            let mut ok = true;
            let mut notes: Vec<String> = Vec::new();

            if want_lan {
                if !was_open {
                    let (success, fb) = publish(host, port, allow_commands);
                    if success {
                        rt.known = true;
                        rt.port = port;
                        if !fb.is_empty() {
                            notes.push(fb);
                        }
                    } else {
                        ok = false;
                        notes.push(format!("开启局域网失败：{fb}"));
                    }
                } else if rt.known {
                    // 已由本模组开启：端口或命令权限变化时重启局域网以套用。
                    if rt.port != port || rt.allow_commands != allow_commands {
                        let (off_ok, off_fb) = unpublish(host);
                        if !off_ok {
                            ok = false;
                            notes.push(format!("重启局域网失败：{off_fb}"));
                        } else {
                            let (on_ok, on_fb) = publish(host, port, allow_commands);
                            if on_ok {
                                rt.port = port;
                                if !on_fb.is_empty() {
                                    notes.push(on_fb);
                                }
                            } else {
                                ok = false;
                                notes.push(format!("重新开启局域网失败：{on_fb}"));
                            }
                        }
                    }
                } else {
                    notes.push("局域网此前由原生世界选项开启，端口/命令权限未改动".to_string());
                }
            } else if was_open {
                let (success, fb) = unpublish(host);
                if success {
                    rt.known = false;
                    notes.push("已关闭局域网".to_string());
                } else {
                    ok = false;
                    notes.push(format!("关闭局域网失败：{fb}"));
                }
            } else {
                rt.known = true;
                rt.port = port;
            }

            // 套用人数上限（局域网已开放时立即生效，否则在 server_tick 中等开放后生效）。
            apply_desired_limit(host, rt);
            let open = host.server_max_players().is_some();
            let max = host.server_max_players().unwrap_or(rt.desired_max);

            let summary = if ok {
                if open {
                    if rt.known {
                        format!(
                            "已生效：局域网开放 · 端口 {} · 最多 {} 人 · 命令权限 {} · 白名单 {} · 强制模式 {}",
                            rt.port,
                            max,
                            if rt.allow_commands { "开" } else { "关" },
                            if rt.whitelist { "开" } else { "关" },
                            if rt.force_game_mode { "开" } else { "关" }
                        )
                    } else {
                        format!(
                            "已生效：局域网开放 · 最多 {} 人（端口沿用原设置）",
                            max
                        )
                    }
                } else if !want_lan {
                    format!(
                        "已保存：局域网关 · 端口 {} · 最多 {} 人（开启局域网后生效）",
                        if rt.known { rt.port } else { port },
                        max
                    )
                } else {
                    format!("已保存：端口 {} · 最多 {} 人", rt.port, max)
                }
            } else {
                format!("应用失败：{}", notes.join("；"))
            };

            make_status(host, rt, ok, summary)
        }
        _ => make_status(host, rt, false, "未知操作"),
    }
}

fn process_requests(host: &mut dyn ServerHost) {
    let queue = bridge::take_queue();
    if queue.is_empty() {
        return;
    }
    let mut rt = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    for (uuid, req) in queue {
        let Some(player) = host.player(uuid) else {
            continue;
        };
        let reply = process_request(host, &mut rt, &req);
        bridge::reply(host, player, &reply);
    }
}

#[mod_api::horizon_mod]
impl Hooks for AdvancedLanMod {
    fn register(&self, registrar: &mut dyn Registrar, context: &RegistrationContext) {
        bridge::register_payload(registrar, context);
    }

    fn client_level_load(&self, host: &mut dyn ClientHost, _event: &mut ClientLevelLoadEvent<'_>) {
        client::on_level_load(host);
    }

    fn client_tick_post(&self, host: &mut dyn ClientHost, event: &mut ClientTickPostEvent) {
        client::tick(host, event);
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        client::draw_screen(host, event);
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        client::mouse_pressed(host, event)
    }

    fn screen_mouse_button_released_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        client::mouse_released(host, event)
    }

    fn screen_mouse_dragged_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseDraggedPreEvent<'_>,
    ) -> Flow {
        client::mouse_dragged(host, event)
    }

    fn screen_key_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenKeyPressedPreEvent<'_>,
    ) -> Flow {
        client::key_pressed(host, event)
    }

    fn screen_char_typed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenCharTypedPreEvent<'_>,
    ) -> Flow {
        client::char_typed(host, event)
    }

    fn server_stopped(&self, _host: &mut dyn ServerHost, _event: &mut ServerStoppedEvent) {
        reset_runtime();
    }

    fn player_login(&self, _host: &mut dyn ServerHost, event: &mut PlayerLoginEvent<'_>) -> Flow {
        let rt = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
        if !rt.whitelist {
            return Flow::Continue;
        }
        let is_host = Some(event.player) == rt.host_uuid;
        let name = event.name.to_ascii_lowercase();
        let listed = WHITELIST_NAMES
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|n| *n == name);
        if is_host || listed {
            Flow::Continue
        } else {
            event.cancelled = true;
            *event.reason = Some(Text::literal("该服务器已启用白名单，你不在白名单中"));
            Flow::Cancel
        }
    }

    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        let (force, mode, host_uuid) = {
            let rt = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
            (rt.force_game_mode, rt.forced_mode, rt.host_uuid)
        };
        if !force {
            return;
        }
        let Some(mode) = mode else {
            return;
        };
        if Some(event.player) == host_uuid {
            return;
        }
        if let Some(player) = host.player(event.player) {
            player.set_game_mode(host, mode);
        }
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if !matches!(
            event.phase,
            ServerTickPhase::ServerTickEnd {
                world_running: true
            }
        ) {
            return;
        }
        process_requests(host);
        let mut rt = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
        apply_desired_limit(host, &mut rt);
    }
}