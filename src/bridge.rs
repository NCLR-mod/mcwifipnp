//! 客户端联机设置界面 ↔ 单人集成服务端的动作通道。

use std::sync::Mutex;

use mod_api::{
    ClientHost, IPayloadContext, PayloadCodec, PayloadId, PlayerRef, Registrar, RegistrationContext,
    ServerHost, ToClient, ToServer,
};

const CMD_CHANNEL: &str = "mcwifipnp:cmd";
const STATUS_CHANNEL: &str = "mcwifipnp:status";

/// 客户端请求。action：1=查询状态，2=应用全部设置。
#[derive(Clone, Debug, Default, PayloadCodec)]
pub struct ClientRequest {
    pub action: i32,
    pub lan: i32,
    pub port: i32,
    pub max_players: i32,
    pub allow_commands: i32,
    pub force_game_mode: i32,
    pub whitelist: i32,
    pub host_uuid: String,
    pub whitelist_names: String,
}

/// 服务端回给界面的状态。
#[derive(Clone, Debug, Default, PayloadCodec)]
pub struct ServerStatus {
    pub ok: i32,
    pub known: i32,
    pub open: i32,
    pub port: i32,
    pub max_players: i32,
    pub allow_commands: i32,
    pub force_game_mode: i32,
    pub whitelist: i32,
    pub text: String,
}

static TO_SERVER: Mutex<Option<ToServer<ClientRequest>>> = Mutex::new(None);
static TO_CLIENT: Mutex<Option<ToClient<ServerStatus>>> = Mutex::new(None);
static QUEUE: Mutex<Vec<(u128, ClientRequest)>> = Mutex::new(Vec::new());

pub fn register_payload(registrar: &mut dyn Registrar, _: &RegistrationContext) {
    let mut handlers = registrar.payload_handlers();
    let mut outgoing = handlers.registrar("1").optional();
    let up = outgoing.play_to_server_typed::<ClientRequest>(
        PayloadId(CMD_CHANNEL.to_string()),
        |req, cx: &mut dyn IPayloadContext| {
            if let Ok(player) = cx.player() {
                QUEUE
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push((player.uuid(), req));
            }
            Ok(())
        },
    );
    *TO_SERVER.lock().unwrap_or_else(|p| p.into_inner()) = Some(up);

    let mut incoming = handlers.registrar("1").optional();
    let down = incoming.play_to_client_typed::<ServerStatus>(
        PayloadId(STATUS_CHANNEL.to_string()),
        |status, _cx: &mut dyn IPayloadContext| {
            crate::client::on_server_status(status);
            Ok(())
        },
    );
    *TO_CLIENT.lock().unwrap_or_else(|p| p.into_inner()) = Some(down);
}

pub fn take_queue() -> Vec<(u128, ClientRequest)> {
    std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|p| p.into_inner()))
}

pub fn send(host: &mut dyn ClientHost, req: &ClientRequest) -> bool {
    let token = TO_SERVER.lock().unwrap_or_else(|p| p.into_inner()).clone();
    match token {
        Some(token) => token.send(host, req).is_ok(),
        None => false,
    }
}

pub fn reply(host: &mut dyn ServerHost, player: PlayerRef, status: &ServerStatus) {
    let token = TO_CLIENT.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if let Some(token) = token {
        let _ = token.send(host, player, status);
    }
}