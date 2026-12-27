//! 世界选项界面入口 + 原版 mcwifipnp「多人游戏」设置页。
//!
//! 1. 原生「世界选项」右侧（窄屏时贴底部）补一个原版 `widget_button` 入口
//!    「打开高级联机设置…」；
//! 2. 点击后关闭世界选项，打开本模组的全屏设置页，按原版 mcwifipnp 布局还原：
//!    局域网开关、命令使用权限、端口号、最大允许玩家数、服务器信息（禁用）、
//!    强制游戏模式、白名单、正版验证（禁用）、UPnP（禁用）、获取 IP（禁用）、
//!    应用更改 / 取消。
//!
//! 所有按钮都用 `Widgets` 的原版按钮绘制，输入框用原版文本框，不自绘按钮色块。

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Mutex;

use mod_api::client::widgets::{Button, Outcome, TextField, WidgetId, Widgets};
use mod_api::{
    ClientHost, ClientTickPostEvent, ConfigPath, Flow, ScreenCharTypedPreEvent,
    ScreenKeyPressedPreEvent, ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent,
    ScreenMouseDraggedPreEvent, ScreenRenderPostEvent, Text,
};

use crate::bridge::{self, ClientRequest, ServerStatus};
use crate::{DEFAULT_MAX_PLAYERS, MAX_PLAYERS_LIMIT, MAX_PORT, MIN_PORT, MOD_ID};

const CONFIG_FILE: &str = "settings.txt";
const WORLD_OPTIONS_ID: &str = "world_options";

const WHITE: u32 = 0xFFFFFFFF;
const LABEL: u32 = 0xFFE6E6E6;
const MUTED: u32 = 0xFFA8B8CC;
const GOOD: u32 = 0xFF7FFFB0;
const BAD: u32 = 0xFFFF8080;

#[derive(Clone, Debug)]
struct Config {
    lan: bool,
    port: String,
    max_players: String,
    allow_commands: bool,
    force_game_mode: bool,
    whitelist: bool,
    whitelist_names: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            lan: false,
            port: "25565".to_string(),
            max_players: DEFAULT_MAX_PLAYERS.to_string(),
            allow_commands: false,
            force_game_mode: false,
            whitelist: false,
            whitelist_names: String::new(),
        }
    }
}

static CONFIG: Mutex<Config> = Mutex::new(Config {
    lan: false,
    port: String::new(),
    max_players: String::new(),
    allow_commands: false,
    force_game_mode: false,
    whitelist: false,
    whitelist_names: String::new(),
});

static ENTRY: Mutex<Option<Entry>> = Mutex::new(None);
static MENU: Mutex<Option<Menu>> = Mutex::new(None);
static OPEN_REQUESTED: AtomicBool = AtomicBool::new(false);
static OPEN_TRIES: AtomicU8 = AtomicU8::new(0);

fn init_config_once() {
    let mut cfg = CONFIG.lock().unwrap_or_else(|p| p.into_inner());
    if cfg.port.is_empty() || cfg.max_players.is_empty() {
        *cfg = Config::default();
    }
}

fn parse_port(text: &str) -> Option<u16> {
    let value = text.trim().parse::<u16>().ok()?;
    (MIN_PORT..=MAX_PORT).contains(&value).then_some(value)
}

fn parse_max(text: &str) -> Option<u32> {
    let value = text.trim().parse::<u32>().ok()?;
    (1..=MAX_PLAYERS_LIMIT).contains(&value).then_some(value)
}

fn parse_bool(value: &str) -> bool {
    matches!(value.trim(), "1" | "true" | "on" | "yes")
}

fn sanitize_names(raw: &str) -> String {
    raw.chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

fn load_config(host: &mut dyn ClientHost) {
    init_config_once();
    let Ok(path) = ConfigPath::new(CONFIG_FILE) else {
        return;
    };
    let Ok(bytes) = host.data_files().read(&path) else {
        return;
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut cfg = CONFIG.lock().unwrap_or_else(|p| p.into_inner());
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "lan" => cfg.lan = parse_bool(value),
            "port" => {
                if let Some(p) = parse_port(value) {
                    cfg.port = p.to_string();
                }
            }
            "max_players" => {
                if let Some(m) = parse_max(value) {
                    cfg.max_players = m.to_string();
                }
            }
            "allow_commands" => cfg.allow_commands = parse_bool(value),
            "force_game_mode" => cfg.force_game_mode = parse_bool(value),
            "whitelist" => cfg.whitelist = parse_bool(value),
            "whitelist_names" => cfg.whitelist_names = sanitize_names(value),
            _ => {}
        }
    }
}

fn save_config(host: &mut dyn ClientHost) {
    let Ok(path) = ConfigPath::new(CONFIG_FILE) else {
        return;
    };
    let cfg = CONFIG.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let text = format!(
        "lan={}\nport={}\nmax_players={}\nallow_commands={}\nforce_game_mode={}\nwhitelist={}\nwhitelist_names={}\n",
        i32::from(cfg.lan),
        cfg.port,
        cfg.max_players,
        i32::from(cfg.allow_commands),
        i32::from(cfg.force_game_mode),
        i32::from(cfg.whitelist),
        cfg.whitelist_names,
    );
    let _ = host.data_files().write(&path, text.as_bytes());
}

pub fn on_level_load(host: &mut dyn ClientHost) {
    init_config_once();
    load_config(host);
    *ENTRY.lock().unwrap_or_else(|p| p.into_inner()) = None;
    *MENU.lock().unwrap_or_else(|p| p.into_inner()) = None;
    OPEN_REQUESTED.store(false, Ordering::Relaxed);
    OPEN_TRIES.store(0, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// 世界选项入口
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum EntryKind {
    Side,
    Strip,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct EntryLayout {
    kind: EntryKind,
    panel: [f32; 4],
    button: [f32; 4],
}

struct Entry {
    size: [f32; 2],
    layout: EntryLayout,
    widgets: Widgets,
    open_id: WidgetId,
}

fn entry_layout(w: f32, h: f32) -> Option<EntryLayout> {
    // 与原生世界选项内容网格对齐：宽 308 居中。
    let left = (w / 2.0).floor() - 154.0;
    let native_right = left + 308.0;
    let side_x = native_right + 22.0;
    let side_w = (w - side_x - 10.0).min(230.0);
    if side_w >= 150.0 {
        let py = 33.0 + 145.0;
        return Some(EntryLayout {
            kind: EntryKind::Side,
            panel: [side_x, py, side_w, 64.0],
            button: [side_x + 8.0, py + 36.0, side_w - 16.0, 20.0],
        });
    }
    if h >= 330.0 {
        let width = (w - 20.0).min(308.0).max(230.0);
        let x = ((w - width) * 0.5).max(4.0);
        let y = h - 33.0 - 30.0;
        return Some(EntryLayout {
            kind: EntryKind::Strip,
            panel: [x, y, width, 26.0],
            button: [x + 4.0, y + 3.0, width - 8.0, 20.0],
        });
    }
    None
}

fn build_entry(size: [f32; 2], layout: EntryLayout) -> Entry {
    let mut widgets = Widgets::new();
    let open_id = widgets.add_button(Button::new(
        layout.button,
        Text::literal("打开高级联机设置…"),
    ));
    Entry {
        size,
        layout,
        widgets,
        open_id,
    }
}

fn current_max_text() -> String {
    init_config_once();
    CONFIG
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .max_players
        .clone()
}

// ---------------------------------------------------------------------------
// 模组设置页
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
struct MenuLayout {
    cw: f32,
    x: f32,
    xr: f32,
    col_w: f32,
    top: f32,
    lan: [f32; 4],
    cmd: [f32; 4],
    port_label: [f32; 2],
    max_label: [f32; 2],
    port_field: [f32; 4],
    max_field: [f32; 4],
    motd_label: [f32; 2],
    motd_field: [f32; 4],
    force: [f32; 4],
    whitelist: [f32; 4],
    online: [f32; 4],
    upnp: [f32; 4],
    ip: [f32; 4],
    status: [f32; 2],
    wl_label: [f32; 2],
    wl_field: [f32; 4],
    hint1: [f32; 2],
    hint2: [f32; 2],
    apply: [f32; 4],
    cancel: [f32; 4],
}

fn menu_layout(w: f32, h: f32) -> MenuLayout {
    let cw = (w - 24.0).clamp(300.0, 520.0).min(w - 8.0);
    let x = ((w - cw) * 0.5).max(4.0);
    let gap = 8.0;
    let col_w = ((cw - gap) * 0.5).max(100.0);
    let xr = x + col_w + gap;
    let top = ((h - 280.0) * 0.5).clamp(8.0, 60.0);
    let row_h = 20.0;
    let footer_y = (h - 28.0).max(top + 280.0);
    MenuLayout {
        cw,
        x,
        xr,
        col_w,
        top,
        lan: [x, top + 22.0, col_w, row_h],
        cmd: [xr, top + 22.0, col_w, row_h],
        port_label: [x, top + 47.0],
        max_label: [xr, top + 47.0],
        port_field: [x, top + 60.0, col_w, row_h],
        max_field: [xr, top + 60.0, col_w, row_h],
        motd_label: [x, top + 86.0],
        motd_field: [x, top + 99.0, cw, row_h],
        force: [x, top + 125.0, col_w, row_h],
        whitelist: [xr, top + 125.0, col_w, row_h],
        online: [x, top + 150.0, cw, row_h],
        upnp: [x, top + 174.0, col_w, row_h],
        ip: [xr, top + 174.0, col_w, row_h],
        status: [x, top + 199.0],
        wl_label: [x, top + 213.0],
        wl_field: [x, top + 226.0, cw, row_h],
        hint1: [x, top + 252.0],
        hint2: [x, top + 264.0],
        apply: [x, footer_y, col_w, row_h],
        cancel: [xr, footer_y, col_w, row_h],
    }
}

struct Menu {
    size: [f32; 2],
    layout: MenuLayout,
    widgets: Widgets,
    port_id: WidgetId,
    max_id: WidgetId,
    wl_id: WidgetId,
    lan_id: WidgetId,
    cmd_id: WidgetId,
    force_id: WidgetId,
    whitelist_id: WidgetId,
    apply_id: WidgetId,
    cancel_id: WidgetId,
    lan_on: bool,
    allow_commands: bool,
    force_game_mode: bool,
    whitelist: bool,
    status: String,
    status_bad: bool,
    pending_apply: bool,
    pending_close: bool,
    dirty: bool,
}

fn onoff(value: bool) -> &'static str {
    if value { "开" } else { "关" }
}

fn refresh_labels(ui: &mut Menu) {
    if let Some(b) = ui.widgets.button_mut(ui.lan_id) {
        b.label = Text::literal(format!("多人游戏：局域网 {}", onoff(ui.lan_on)));
    }
    if let Some(b) = ui.widgets.button_mut(ui.cmd_id) {
        b.label = Text::literal(format!("命令使用权限：{}", onoff(ui.allow_commands)));
    }
    if let Some(b) = ui.widgets.button_mut(ui.force_id) {
        b.label = Text::literal(format!("强制游戏模式：{}", onoff(ui.force_game_mode)));
    }
    if let Some(b) = ui.widgets.button_mut(ui.whitelist_id) {
        b.label = Text::literal(format!("白名单：{}", onoff(ui.whitelist)));
    }
}

fn build_menu(size: [f32; 2], layout: MenuLayout) -> Menu {
    init_config_once();
    let cfg = CONFIG.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let mut widgets = Widgets::new();

    let mut port = TextField::new(layout.port_field, 5);
    port.set_value(&cfg.port);
    port.suggestion = Some("1024–65535".to_string());
    let port_id = widgets.add_text_field(port);

    let mut max = TextField::new(layout.max_field, 2);
    max.set_value(&cfg.max_players);
    max.suggestion = Some(DEFAULT_MAX_PLAYERS.to_string());
    let max_id = widgets.add_text_field(max);

    // 当前 NCLR wasm 模组接口没有 MOTD 写入口：保留原版输入框位置但禁用并注明。
    let mut motd = TextField::new(layout.motd_field, 64);
    motd.active = false;
    motd.set_value("当前引擎未开放 MOTD 修改");
    let _motd_id = widgets.add_text_field(motd);

    let mut wl_field = TextField::new(layout.wl_field, 200);
    wl_field.set_value(&cfg.whitelist_names);
    wl_field.suggestion = Some("逗号分隔玩家名，如 Steve,Alex".to_string());
    let wl_id = widgets.add_text_field(wl_field);

    let lan_id = widgets.add_button(Button::new(layout.lan, Text::literal("")));
    let cmd_id = widgets.add_button(Button::new(layout.cmd, Text::literal("")));
    let force_id = widgets.add_button(Button::new(layout.force, Text::literal("")));
    let whitelist_id = widgets.add_button(Button::new(layout.whitelist, Text::literal("")));

    let mut online_btn = Button::new(layout.online, Text::literal("正版验证：不可用（引擎接口未开放）"));
    online_btn.active = false;
    let _online_id = widgets.add_button(online_btn);

    let mut upnp_btn = Button::new(layout.upnp, Text::literal("UPnP 映射端口：不可用"));
    upnp_btn.active = false;
    let _upnp_id = widgets.add_button(upnp_btn);

    let mut ip_btn = Button::new(layout.ip, Text::literal("获取 IP：不可用"));
    ip_btn.active = false;
    let _ip_id = widgets.add_button(ip_btn);

    let apply_id = widgets.add_button(Button::new(layout.apply, Text::literal("应用更改")));
    let cancel_id = widgets.add_button(Button::new(layout.cancel, Text::literal("取消")));

    let mut ui = Menu {
        size,
        layout,
        widgets,
        port_id,
        max_id,
        wl_id,
        lan_id,
        cmd_id,
        force_id,
        whitelist_id,
        apply_id,
        cancel_id,
        lan_on: cfg.lan,
        allow_commands: cfg.allow_commands,
        force_game_mode: cfg.force_game_mode,
        whitelist: cfg.whitelist,
        status: "点「应用更改」后生效；局域网开关 / 端口 / 命令权限走服务端 publish 接口".to_string(),
        status_bad: false,
        pending_apply: false,
        pending_close: false,
        dirty: false,
    };
    refresh_labels(&mut ui);
    ui
}

fn field_value(ui: &Menu, id: WidgetId) -> String {
    ui.widgets
        .text_field(id)
        .map(|f| f.value().trim().to_string())
        .unwrap_or_default()
}

fn store_fields(ui: &mut Menu) {
    let port = field_value(ui, ui.port_id);
    let max = field_value(ui, ui.max_id);
    let names = ui
        .widgets
        .text_field(ui.wl_id)
        .map(|f| f.value().to_string())
        .unwrap_or_default();
    let mut cfg = CONFIG.lock().unwrap_or_else(|p| p.into_inner());
    if !port.is_empty() {
        cfg.port = port;
    }
    if !max.is_empty() {
        cfg.max_players = max;
    }
    cfg.whitelist_names = sanitize_names(&names);
    cfg.lan = ui.lan_on;
    cfg.allow_commands = ui.allow_commands;
    cfg.force_game_mode = ui.force_game_mode;
    cfg.whitelist = ui.whitelist;
    ui.dirty = true;
}

fn submit_apply(ui: &mut Menu) {
    let port_text = field_value(ui, ui.port_id);
    let max_text = field_value(ui, ui.max_id);
    let Some(port) = parse_port(&port_text) else {
        ui.status = "端口无效，请输入 1024 至 65535".to_string();
        ui.status_bad = true;
        return;
    };
    let Some(max) = parse_max(&max_text) else {
        ui.status = "最大玩家数无效，请输入 1 至 64".to_string();
        ui.status_bad = true;
        return;
    };
    if let Some(f) = ui.widgets.text_field_mut(ui.port_id) {
        f.set_value(&port.to_string());
    }
    if let Some(f) = ui.widgets.text_field_mut(ui.max_id) {
        f.set_value(&max.to_string());
    }
    store_fields(ui);
    ui.pending_apply = true;
    ui.status = "正在应用…".to_string();
    ui.status_bad = false;
}

fn handle_menu_outcome(ui: &mut Menu, outcome: Outcome) {
    match outcome {
        Outcome::Pressed(id) => {
            if id == ui.lan_id {
                ui.lan_on = !ui.lan_on;
                refresh_labels(ui);
                store_fields(ui);
            } else if id == ui.cmd_id {
                ui.allow_commands = !ui.allow_commands;
                refresh_labels(ui);
                store_fields(ui);
            } else if id == ui.force_id {
                ui.force_game_mode = !ui.force_game_mode;
                refresh_labels(ui);
                store_fields(ui);
            } else if id == ui.whitelist_id {
                ui.whitelist = !ui.whitelist;
                refresh_labels(ui);
                store_fields(ui);
            } else if id == ui.apply_id {
                submit_apply(ui);
            } else if id == ui.cancel_id {
                ui.pending_close = true;
            }
        }
        Outcome::Changed(id) => {
            if id == ui.port_id || id == ui.max_id || id == ui.wl_id {
                store_fields(ui);
            }
        }
        Outcome::Submitted(id) => {
            if id == ui.port_id || id == ui.max_id {
                submit_apply(ui);
            } else if id == ui.wl_id {
                store_fields(ui);
            }
        }
        _ => {}
    }
}

pub fn on_server_status(status: ServerStatus) {
    let mut guard = MENU.lock().unwrap_or_else(|p| p.into_inner());
    let Some(ui) = guard.as_mut() else {
        return;
    };
    ui.status = status.text.clone();
    ui.status_bad = status.ok == 0;

    // 原生世界选项已开启局域网但本模组不知道端口：至少把开关同步为开。
    if status.open != 0 && status.known == 0 {
        ui.lan_on = true;
    }
    if status.known != 0 {
        ui.lan_on = status.open != 0;
        ui.allow_commands = status.allow_commands != 0;
        ui.force_game_mode = status.force_game_mode != 0;
        ui.whitelist = status.whitelist != 0;
        if status.port > 0 {
            if let Some(f) = ui.widgets.text_field_mut(ui.port_id) {
                f.set_value(&status.port.to_string());
            }
        }
        if status.max_players > 0 {
            if let Some(f) = ui.widgets.text_field_mut(ui.max_id) {
                f.set_value(&status.max_players.to_string());
            }
        }
        refresh_labels(ui);
        // 服务端已确认的状态同步进本地配置，避免下次打开回到旧值。
        let mut cfg = CONFIG.lock().unwrap_or_else(|p| p.into_inner());
        cfg.lan = ui.lan_on;
        cfg.allow_commands = ui.allow_commands;
        cfg.force_game_mode = ui.force_game_mode;
        cfg.whitelist = ui.whitelist;
        if status.port > 0 {
            cfg.port = status.port.to_string();
        }
        if status.max_players > 0 {
            cfg.max_players = status.max_players.to_string();
        }
        ui.dirty = true;
    }
}

fn query_request(host: &mut dyn ClientHost) -> ClientRequest {
    let host_uuid = host
        .local_player()
        .map(|p| p.uuid().to_string())
        .unwrap_or_default();
    ClientRequest {
        action: 1,
        host_uuid,
        ..Default::default()
    }
}

fn apply_request(host: &mut dyn ClientHost, ui: &Menu) -> ClientRequest {
    let host_uuid = host
        .local_player()
        .map(|p| p.uuid().to_string())
        .unwrap_or_default();
    let port = parse_port(&field_value(ui, ui.port_id)).unwrap_or(25565) as i32;
    let max_players = parse_max(&field_value(ui, ui.max_id)).unwrap_or(DEFAULT_MAX_PLAYERS) as i32;
    let names = ui
        .widgets
        .text_field(ui.wl_id)
        .map(|f| f.value().to_string())
        .unwrap_or_default();
    ClientRequest {
        action: 2,
        lan: i32::from(ui.lan_on),
        port,
        max_players,
        allow_commands: i32::from(ui.allow_commands),
        force_game_mode: i32::from(ui.force_game_mode),
        whitelist: i32::from(ui.whitelist),
        host_uuid,
        whitelist_names: names,
    }
}

pub fn tick(host: &mut dyn ClientHost, _event: &mut ClientTickPostEvent) {
    if !host.on(MOD_ID) {
        return;
    }

    // 点击入口：先关掉世界选项，再打开模组设置页；若同一 tick 未打开则下 tick 重试。
    if OPEN_REQUESTED.swap(false, Ordering::Relaxed) {
        // 世界选项按 Escape 会先退回暂停菜单，再按一次 Escape 才回到游戏；
        // 模组屏幕只能在 Screen::Playing 上打开，所以这里连续关闭两层。
        let _ = host.close_screen();
        let _ = host.close_screen();
        if host.mod_screen_open(MOD_ID) {
            *MENU.lock().unwrap_or_else(|p| p.into_inner()) = None;
            OPEN_TRIES.store(0, Ordering::Relaxed);
            let req = query_request(host);
            let _ = bridge::send(host, &req);
        } else if OPEN_TRIES.fetch_add(1, Ordering::Relaxed) < 10 {
            OPEN_REQUESTED.store(true, Ordering::Relaxed);
        } else {
            OPEN_TRIES.store(0, Ordering::Relaxed);
        }
    }

    let menu_open = host.mod_screen() == Some(MOD_ID);
    if !menu_open {
        let mut guard = MENU.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_some() {
            *guard = None;
        }
        return;
    }

    let (apply, close, dirty) = {
        let mut guard = MENU.lock().unwrap_or_else(|p| p.into_inner());
        let Some(ui) = guard.as_mut() else {
            return;
        };
        (
            std::mem::take(&mut ui.pending_apply),
            std::mem::take(&mut ui.pending_close),
            std::mem::take(&mut ui.dirty),
        )
    };
    if close {
        let _ = host.mod_screen_close(MOD_ID);
        return;
    }
    if dirty {
        save_config(host);
    }
    if apply {
        let req = {
            let guard = MENU.lock().unwrap_or_else(|p| p.into_inner());
            let Some(ui) = guard.as_ref() else {
                return;
            };
            apply_request(host, ui)
        };
        let _ = bridge::send(host, &req);
    }
}

fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

pub fn draw_screen(host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
    if event.screen.id == WORLD_OPTIONS_ID {
        draw_entry_with_host(host, event);
        return;
    }
    if host.mod_screen() != Some(MOD_ID) {
        return;
    }
    draw_menu(host, event);
}

fn draw_entry_with_host(host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
    let [w, h] = event.draw.size();
    let Some(layout) = entry_layout(w, h) else {
        *ENTRY.lock().unwrap_or_else(|p| p.into_inner()) = None;
        return;
    };
    let mut guard = ENTRY.lock().unwrap_or_else(|p| p.into_inner());
    if guard.as_ref().is_none_or(|e| {
        (e.size[0] - w).abs() > 0.5 || (e.size[1] - h).abs() > 0.5 || e.layout != layout
    }) {
        *guard = Some(build_entry([w, h], layout));
    }
    let entry = guard.as_mut().expect("entry built above");
    let [px, py, pw, ph] = layout.panel;

    event.draw.fill(layout.panel, 0xE8121620);
    event.draw.fill([px, py, pw, 1.0], 0xFF8B6B2E);
    event.draw.fill([px, py + ph - 1.0, pw, 1.0], 0xFF8B6B2E);
    match layout.kind {
        EntryKind::Side => {
            event.draw.text("高级联机设置", [px + 8.0, py + 6.0], WHITE, true);
            event.draw.text(
                "局域网 / 人数 / 白名单 / 强制模式",
                [px + 8.0, py + 21.0],
                MUTED,
                false,
            );
        }
        EntryKind::Strip => {
            event.draw.text(
                &format!("高级联机设置（当前最多 {} 人）", current_max_text()),
                [px + 8.0, py + 6.0],
                MUTED,
                false,
            );
        }
    }
    let _ = entry.widgets.draw(event.draw, host, event.screen.mouse);
}

fn draw_menu(host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
    let [w, h] = event.draw.size();
    let layout = menu_layout(w, h);
    let mut guard = MENU.lock().unwrap_or_else(|p| p.into_inner());
    if guard.as_ref().is_none_or(|ui| {
        (ui.size[0] - w).abs() > 0.5 || (ui.size[1] - h).abs() > 0.5 || ui.layout != layout
    }) {
        *guard = Some(build_menu([w, h], layout));
    }
    let ui = guard.as_mut().expect("menu built above");

    // 半透明遮罩压暗背景，内容全部使用原版控件与文本。
    event.draw.fill([0.0, 0.0, w, h], 0xC8080B12);

    let title = "多人游戏";
    let tw = event.draw.text_width(title);
    event.draw.text(title, [layout.x + (layout.cw - tw) * 0.5, layout.top], WHITE, true);

    event.draw.text("端口号", layout.port_label, LABEL, false);
    event.draw.text("最大允许玩家数", layout.max_label, LABEL, false);
    event.draw.text("服务器信息（当前引擎未开放 MOTD 修改）", layout.motd_label, MUTED, false);
    event.draw.text("白名单玩家名（逗号分隔；房主始终允许）", layout.wl_label, LABEL, false);

    let status = clip_chars(&ui.status, 58);
    event.draw.text(
        &status,
        layout.status,
        if ui.status_bad { BAD } else { GOOD },
        false,
    );
    event.draw.text(
        "灰置项（正版验证 / UPnP / 获取 IP / MOTD）当前 NCLR 模组接口不支持，点击无反应。",
        layout.hint1,
        MUTED,
        false,
    );
    event.draw.text(
        "白名单会拦截新登录；强制游戏模式把房主当前模式套给后加入的玩家。",
        layout.hint2,
        MUTED,
        false,
    );

    let _ = ui.widgets.draw(event.draw, host, event.screen.mouse);
}

fn is_world_options(event_screen_id: &str) -> bool {
    event_screen_id == WORLD_OPTIONS_ID
}

pub fn mouse_pressed(
    host: &dyn ClientHost,
    event: &mut ScreenMouseButtonPressedPreEvent<'_>,
) -> Flow {
    if is_world_options(event.screen.id) {
        let mut guard = ENTRY.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = guard.as_mut() else {
            return Flow::Continue;
        };
        let outcome = entry
            .widgets
            .mouse_pressed(host, event.screen.mouse, event.button, event.modifiers);
        if matches!(outcome, Outcome::Pressed(id) if id == entry.open_id) {
            OPEN_REQUESTED.store(true, Ordering::Relaxed);
            OPEN_TRIES.store(0, Ordering::Relaxed);
        }
        if outcome.handled() {
            event.cancelled = true;
        }
        return Flow::Continue;
    }
    if host.mod_screen() != Some(MOD_ID) {
        return Flow::Continue;
    }
    let mut guard = MENU.lock().unwrap_or_else(|p| p.into_inner());
    let Some(ui) = guard.as_mut() else {
        return Flow::Continue;
    };
    let outcome = ui
        .widgets
        .mouse_pressed(host, event.screen.mouse, event.button, event.modifiers);
    handle_menu_outcome(ui, outcome);
    if outcome.handled() {
        event.cancelled = true;
    }
    Flow::Continue
}

pub fn mouse_released(
    host: &dyn ClientHost,
    event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
) -> Flow {
    if is_world_options(event.screen.id) {
        let mut guard = ENTRY.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = guard.as_mut() else {
            return Flow::Continue;
        };
        if entry.widgets.mouse_released(event.button).handled() {
            event.cancelled = true;
        }
        return Flow::Continue;
    }
    if host.mod_screen() != Some(MOD_ID) {
        return Flow::Continue;
    }
    let mut guard = MENU.lock().unwrap_or_else(|p| p.into_inner());
    let Some(ui) = guard.as_mut() else {
        return Flow::Continue;
    };
    if ui.widgets.mouse_released(event.button).handled() {
        event.cancelled = true;
    }
    Flow::Continue
}

pub fn mouse_dragged(
    host: &dyn ClientHost,
    event: &mut ScreenMouseDraggedPreEvent<'_>,
) -> Flow {
    if is_world_options(event.screen.id) {
        let mut guard = ENTRY.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = guard.as_mut() else {
            return Flow::Continue;
        };
        let outcome = entry
            .widgets
            .mouse_dragged(host, event.screen.mouse, event.button);
        if outcome.handled() {
            event.cancelled = true;
        }
        return Flow::Continue;
    }
    if host.mod_screen() != Some(MOD_ID) {
        return Flow::Continue;
    }
    let mut guard = MENU.lock().unwrap_or_else(|p| p.into_inner());
    let Some(ui) = guard.as_mut() else {
        return Flow::Continue;
    };
    let outcome = ui
        .widgets
        .mouse_dragged(host, event.screen.mouse, event.button);
    if outcome.handled() {
        event.cancelled = true;
    }
    Flow::Continue
}

pub fn key_pressed(host: &dyn ClientHost, event: &mut ScreenKeyPressedPreEvent<'_>) -> Flow {
    if is_world_options(event.screen.id) {
        let mut guard = ENTRY.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = guard.as_mut() else {
            return Flow::Continue;
        };
        let outcome = entry.widgets.key_pressed(host, event.key, event.modifiers);
        if matches!(outcome, Outcome::Pressed(id) if id == entry.open_id) {
            OPEN_REQUESTED.store(true, Ordering::Relaxed);
            OPEN_TRIES.store(0, Ordering::Relaxed);
        }
        if outcome.handled() {
            event.cancelled = true;
        }
        return Flow::Continue;
    }
    if host.mod_screen() != Some(MOD_ID) {
        return Flow::Continue;
    }
    let mut guard = MENU.lock().unwrap_or_else(|p| p.into_inner());
    let Some(ui) = guard.as_mut() else {
        return Flow::Continue;
    };
    let outcome = ui.widgets.key_pressed(host, event.key, event.modifiers);
    handle_menu_outcome(ui, outcome);
    if outcome.handled() {
        event.cancelled = true;
    }
    Flow::Continue
}

pub fn char_typed(host: &dyn ClientHost, event: &mut ScreenCharTypedPreEvent<'_>) -> Flow {
    if is_world_options(event.screen.id) {
        let mut guard = ENTRY.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = guard.as_mut() else {
            return Flow::Continue;
        };
        if entry.widgets.char_typed(host, event.c).handled() {
            event.cancelled = true;
        }
        return Flow::Continue;
    }
    if host.mod_screen() != Some(MOD_ID) {
        return Flow::Continue;
    }
    let mut guard = MENU.lock().unwrap_or_else(|p| p.into_inner());
    let Some(ui) = guard.as_mut() else {
        return Flow::Continue;
    };
    let outcome = ui.widgets.char_typed(host, event.c);
    handle_menu_outcome(ui, outcome);
    if outcome.handled() {
        event.cancelled = true;
    }
    Flow::Continue
}