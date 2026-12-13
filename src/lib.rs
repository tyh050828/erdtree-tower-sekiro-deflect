//! 黄金树爬塔（Erdtree Tower）全职业通用玩法扩展插件：只狼弹刀余烬包（苇名剑道）。
//! 基于 Erdtree Tower Plugin SDK v1 (`erdtree_tower_api_v1.h`)，`scope = TOWER_SCOPE_GAMEPLAY`。
//! 兼容黄金树爬塔 2.6.0+ 与艾尔登法环本体 2.6.x / 2.7.0 / 2.7.1 / 2.7.2.0（零硬编码 RVA，特征码扫描叠加挂钩）。

mod damage_hook;
mod hud;

use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use eldenring::cs::{
    CSFeManHudState, CSFeManImp, ChrIns, EquipParamGoods, FieldInsHandle, SoloParamRepository,
    SpEffectParam, WorldChrMan,
};
use fromsoftware_shared::FromStatic;

use hud::SekiroHudState;

const API_VERSION: u32 = 1;
const SCOPE_GAMEPLAY: u32 = 1;
const TOWER_OK: i32 = 0;
const TOWER_ERR_INVALID_ARG: i32 = -1;

// 反弹硬露滴道具 ID（SOTE DLC）
const DEFLECTING_HARDTEAR_GOODS_ID: u32 = 2_011_070;

const ID_EMBER_CORE: &str = "tyh050828.sekiro:hesitation_is_defeat";
const ID_EMBER_RHAPSODY: &str = "tyh050828.sekiro:clash_rhapsody";
const ID_EMBER_DEATHBLOW: &str = "tyh050828.sekiro:shinobi_deathblow";

#[allow(dead_code)]
const ALL_EMBER_IDS: [&str; 3] = [ID_EMBER_CORE, ID_EMBER_RHAPSODY, ID_EMBER_DEATHBLOW];

const ID_EVENT_ASHINA_SCROLL: &str = "tyh050828.sekiro:ashina_scroll";
const KEY_LAST_EVENT_NODE: &str = "tyh050828.sekiro:last_ev_node";
const KEY_TEMP_CORE: &str = "tyh050828.sekiro:temp_core";

const BIT_CORE: u32 = 1 << 0;
const BIT_RHAPSODY: u32 = 1 << 1;
const BIT_DEATHBLOW: u32 = 1 << 2;

const DEFLECT_WINDOW_MS: u64 = 260;
const DEFLECT_DEBOUNCE_MS: u64 = 250;
const HARDTEAR_REAPPLY_MS: u64 = 1_500;
const MOMENTUM_DURATION_MS: u64 = 6_000;
const COUNTER_OR_CRIT_LATCH_MS: u64 = 800;
const MULTI_HIT_COUNTER_WINDOW_MS: u64 = 120;
const DEATHBLOW_COOLDOWN_MS: u64 = 2_000;
const DEFLECT_STAMINA_RESTORE: i32 = 18;
const EVENT_BONUS_RUNES: i32 = 3_000;

const EMBER_ICON_SEKIRO: &[u8] = include_bytes!("../assets/ember_sekiro.rgba");

#[repr(C)]
pub struct TowerModDesc {
    pub id: *const c_char,
    pub version: *const c_char,
    pub name: *const c_char,
    pub author: *const c_char,
    pub scope: u32,
}

#[repr(C)]
pub struct TowerEmberDef {
    pub id: *const c_char,
    pub name: *const c_char,
    pub effect: *const c_char,
    pub quality: u8,
    pub class_mask: u8,
    pub weight: u16,
}

#[repr(C)]
pub struct TowerClassDef {
    pub id: *const c_char,
    pub name: *const c_char,
    pub role: *const c_char,
    pub passive_name: *const c_char,
    pub passive_desc: *const c_char,
    pub base_class_index: u8,
    pub starting_talisman: u32,
    pub starting_items: *const [i32; 3],
    pub starting_item_count: u32,
}

#[repr(C)]
pub struct TowerBossAffixDef {
    pub id: *const c_char,
    pub title: *const c_char,
    pub desc: *const c_char,
    pub weight: u16,
    pub hp_rate: f32,
    pub atk_rate: f32,
    pub damage_cut_rate: f32,
}

#[repr(C)]
pub struct TowerEventDef {
    pub id: *const c_char,
    pub title: *const c_char,
    pub desc: *const c_char,
    pub weight: u16,
    pub min_act: u8,
}

#[repr(C)]
pub struct TowerShopItemDef {
    pub id: *const c_char,
    pub item_kind: u8,
    pub item_id: i32,
    pub price: i32,
    pub quantity: i16,
    pub weight: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TowerRunSnapshot {
    pub active: u8,
    pub in_combat: u8,
    pub act: u8,
    pub base_class_index: u8,
    pub node_id: u32,
    pub seed: u64,
    pub player_hp: i32,
    pub player_max_hp: i32,
    pub player_fp: i32,
    pub player_max_fp: i32,
}

#[repr(C)]
pub struct TowerTickContext {
    pub snapshot: TowerRunSnapshot,
    pub uptime_ms: u64,
}

#[repr(C)]
pub struct TowerRunContext {
    pub snapshot: TowerRunSnapshot,
}

#[repr(C)]
pub struct TowerRoomContext {
    pub snapshot: TowerRunSnapshot,
    pub room_kind: u8,
    pub cleared: u8,
    pub custom_event_id: *const c_char,
}

#[repr(C)]
pub struct TowerHitContext {
    pub target_is_player: u8,
    pub attacker_is_player: u8,
    pub damage: i32,
    pub hp_before: i32,
}

#[repr(C)]
pub struct TowerHooksV1 {
    pub on_tick: Option<extern "C" fn(*const TowerTickContext)>,
    pub on_run_start: Option<extern "C" fn(*const TowerRunContext)>,
    pub on_room_enter: Option<extern "C" fn(*const TowerRoomContext)>,
    pub on_room_clear: Option<extern "C" fn(*const TowerRoomContext)>,
    pub on_damage_hit: Option<extern "C" fn(*const TowerHitContext)>,
    pub on_player_dodge: Option<extern "C" fn(*const TowerTickContext)>,
}

#[repr(C)]
pub struct TowerPluginApiV1 {
    pub api_version: u32,
    pub struct_size: u32,
    pub register_mod: extern "C" fn(*const TowerModDesc) -> i32,
    pub log_message: extern "C" fn(i32, *const c_char),
    pub register_ember: extern "C" fn(i32, *const TowerEmberDef) -> i32,
    pub register_class: extern "C" fn(i32, *const TowerClassDef) -> i32,
    pub register_boss_affix: extern "C" fn(i32, *const TowerBossAffixDef) -> i32,
    pub register_event: extern "C" fn(i32, *const TowerEventDef) -> i32,
    pub register_shop_item: extern "C" fn(i32, *const TowerShopItemDef) -> i32,
    pub register_hooks: extern "C" fn(i32, *const TowerHooksV1) -> i32,
    pub give_item: extern "C" fn(i32, i32, i32) -> i32,
    pub apply_player_speffect: extern "C" fn(i32) -> i32,
    pub remove_player_speffect: extern "C" fn(i32) -> i32,
    pub show_notice: extern "C" fn(*const c_char, u32) -> i32,
    pub has_custom_ember: extern "C" fn(*const c_char) -> i32,
    pub grant_custom_ember: extern "C" fn(*const c_char) -> i32,
    pub get_custom_state: extern "C" fn(*const c_char, *mut c_char, u32) -> i32,
    pub set_custom_state: extern "C" fn(*const c_char, *const c_char) -> i32,
    pub query_run_snapshot: extern "C" fn(*mut TowerRunSnapshot) -> i32,
    pub register_fmg_text: extern "C" fn(i32, *const c_char) -> i32,
    pub register_image: Option<extern "C" fn(i32, *const c_char, *const u8, u32, u32) -> i32>,
    pub set_ember_icon: Option<extern "C" fn(i32, *const c_char, *const c_char) -> i32>,
    pub set_class_art: Option<extern "C" fn(i32, *const c_char, *const c_char) -> i32>,
    pub set_class_rules: Option<extern "C" fn(i32, *const c_char, *const std::ffi::c_void) -> i32>,
    pub register_class_hooks: Option<extern "C" fn(i32, *const c_char, *const TowerHooksV1) -> i32>,
    pub get_custom_class_id: Option<extern "C" fn(*mut c_char, u32) -> i32>,
}

static HOST_API: AtomicUsize = AtomicUsize::new(0);
static MOD_HANDLE: AtomicI32 = AtomicI32::new(-1);
static HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);

// -1 = 未探测, 0 = 无 DLC/未找到露滴特效, >0 = 反弹硬露滴 SpEffectParam ID
static HARDTEAR_SPEFFECT_ID: AtomicI32 = AtomicI32::new(-1);
static HAS_NATIVE_HARDTEAR: AtomicBool = AtomicBool::new(false);

// 伤害钩子快路径原子状态
static ACTIVE: AtomicBool = AtomicBool::new(false);
static OWNER_BITS: AtomicU64 = AtomicU64::new(0);
static EMBER_FLAGS: AtomicU32 = AtomicU32::new(0);
static UPTIME_MS: AtomicU64 = AtomicU64::new(0);
static GUARDING: AtomicBool = AtomicBool::new(false);
static GUARD_PRESSED_AT_MS: AtomicU64 = AtomicU64::new(0);
static DEFLECT_HIT_FLAG: AtomicBool = AtomicBool::new(false);
static LAST_ATTACKER_BITS: AtomicU64 = AtomicU64::new(0);
static LAST_ATTACKER_AT_MS: AtomicU64 = AtomicU64::new(0);

static COUNTER_OR_CRIT_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static MOMENTUM_STACKS: AtomicU8 = AtomicU8::new(0);
static MOMENTUM_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static MOMENTUM_LATCH_BONUS: AtomicU8 = AtomicU8::new(0);
static MOMENTUM_LATCH_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static PENDING_EVENT_RUNES_DELTA: AtomicI32 = AtomicI32::new(0);

static RUNTIME: OnceLock<Mutex<RuntimeState>> = OnceLock::new();

#[derive(Default)]
struct RuntimeState {
    prev_guard: bool,
    prev_stamina: i32,
    prev_crit: bool,
    last_anim: i32,
    last_deflect_ms: u64,
    last_hardtear_apply_ms: u64,
    last_deathblow_ms: u64,
    last_event_node: Option<String>,
}

fn runtime_state() -> &'static Mutex<RuntimeState> {
    RUNTIME.get_or_init(|| Mutex::new(RuntimeState::default()))
}

fn api_ref() -> Option<&'static TowerPluginApiV1> {
    let ptr = HOST_API.load(Ordering::Acquire) as *const TowerPluginApiV1;
    unsafe { ptr.as_ref() }
}

pub(crate) fn emit_log(msg: impl Into<String>) {
    let Some(api) = api_ref() else { return };
    let handle = MOD_HANDLE.load(Ordering::Acquire);
    if handle >= 0
        && let Ok(c) = CString::new(msg.into())
    {
        (api.log_message)(handle, c.as_ptr());
    }
}

fn show_notice(msg: &str, duration_ms: u32) {
    let Some(api) = api_ref() else { return };
    if let Ok(c) = CString::new(msg) {
        let _ = (api.show_notice)(c.as_ptr(), duration_ms);
    }
}

fn has_ember(id: &str) -> bool {
    let Some(api) = api_ref() else { return false };
    let Ok(c) = CString::new(id) else {
        return false;
    };
    (api.has_custom_ember)(c.as_ptr()) == 1
}

fn grant_ember(id: &str) {
    let Some(api) = api_ref() else { return };
    if let Ok(c) = CString::new(id) {
        let _ = (api.grant_custom_ember)(c.as_ptr());
    }
}

fn get_state_string(key: &str) -> Option<String> {
    let api = api_ref()?;
    let ckey = CString::new(key).ok()?;
    let mut buf = [0u8; 64];
    let rc = (api.get_custom_state)(ckey.as_ptr(), buf.as_mut_ptr() as *mut c_char, buf.len() as u32);
    if rc <= 0 {
        return None;
    }
    let len = (rc as usize).min(buf.len() - 1);
    std::str::from_utf8(&buf[..len])
        .ok()
        .map(|s| s.trim().to_owned())
}

fn set_state_string(key: &str, val: &str) {
    let Some(api) = api_ref() else { return };
    if let (Ok(k), Ok(v)) = (CString::new(key), CString::new(val)) {
        let _ = (api.set_custom_state)(k.as_ptr(), v.as_ptr());
    }
}

fn read_cstr(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

pub fn event_node_key(seed: u64, act: u8, node_id: u32) -> String {
    format!("{seed}:{act}:{node_id}")
}

/// 纯函数：计算本次精准弹刀反削攻击者的韧性值（防止高频连段 1 秒内无限跪地）
pub fn deflect_poise_shred(max_poise: f32, has_rhapsody: bool) -> f32 {
    if !max_poise.is_finite() || max_poise <= 0.5 {
        return 0.0;
    }
    let (pct, cap) = if has_rhapsody {
        (0.15_f64, 22.0_f64)
    } else {
        (0.10_f64, 15.0_f64)
    };
    ((f64::from(max_poise) * pct).clamp(1.0, cap)) as f32
}

/// 纯函数：将削韧应用到目标韧性上，最低保留 `0.5`（一触即破，由下记防反/轻击处决终结）
pub fn apply_poise_shred(cur_poise: f32, max_poise: f32, has_rhapsody: bool) -> (f32, f32) {
    let shred = deflect_poise_shred(max_poise, has_rhapsody);
    if !cur_poise.is_finite() || cur_poise <= 0.5 || shred <= 0.0 {
        return (cur_poise, 0.0);
    }
    let next = (cur_poise - shred).max(0.5);
    (next, (cur_poise - next).max(0.0))
}

/// 纯函数：剑势层数（0~5）对应的下记防反/处决额外增伤百分比（上限 +40%）
pub fn momentum_bonus_pct(stacks: u8) -> u32 {
    u32::from(stacks.min(5)) * 8
}

/// 纯函数：按剑势增伤百分比缩放输出伤害
pub fn scale_momentum_damage(damage: i32, bonus_pct: u32) -> i32 {
    if damage <= 0 || bonus_pct == 0 {
        return damage;
    }
    ((i64::from(damage) * i64::from(100 + bonus_pct)) / 100).max(1) as i32
}

/// 纯函数：「忍杀 · 血樱息吹」处决回血量（15% 最大生命，至少 1）
pub fn deathblow_heal_amount(max_hp: i32) -> i32 {
    if max_hp <= 0 {
        return 0;
    }
    ((i64::from(max_hp) * 15) / 100).max(1) as i32
}

/// 零 RVA 动态解析「反弹硬露滴（2011070）」的 SpEffect ID
fn resolve_hardtear_speffect_id() -> Option<i32> {
    let cached = HARDTEAR_SPEFFECT_ID.load(Ordering::Acquire);
    if cached > 0 {
        return Some(cached);
    }
    if cached == 0 {
        return None;
    }
    let res = catch_unwind(AssertUnwindSafe(|| {
        let params = unsafe { SoloParamRepository::instance() }.ok()?;
        let row = params.get::<EquipParamGoods>(DEFLECTING_HARDTEAR_GOODS_ID)?;
        let sp_id = row.ref_id_default();
        if row.ref_category() == 2 && sp_id > 0 && params.get::<SpEffectParam>(sp_id as u32).is_some()
        {
            Some(sp_id)
        } else {
            None
        }
    }))
    .ok()
    .flatten();
    match res {
        Some(id) => {
            HARDTEAR_SPEFFECT_ID.store(id, Ordering::Release);
            HAS_NATIVE_HARDTEAR.store(true, Ordering::Release);
            emit_log(format!("resolved Deflecting Hardtear SpEffect id={id}"));
            Some(id)
        }
        None => {
            HARDTEAR_SPEFFECT_ID.store(0, Ordering::Release);
            HAS_NATIVE_HARDTEAR.store(false, Ordering::Release);
            emit_log("Deflecting Hardtear SpEffect unavailable (using before_hp fallback)");
            None
        }
    }
}

fn current_anim(chr: &ChrIns) -> i32 {
    let t = &chr.modules.time_act;
    t.anim_queue.get(t.read_idx as usize).map_or(-1, |a| a.anim_id)
}

fn is_guard_hit_anim(anim: i32) -> bool {
    let motion = anim % 1_000_000;
    matches!(motion, 22000..=22999)
}

fn is_guard_counter_anim(anim: i32) -> bool {
    let motion = anim % 1_000_000;
    matches!(motion, 34000..=34999)
}

#[inline]
fn is_valid_user_ptr(addr: usize) -> bool {
    addr > 0x10000 && addr < 0x7FFF_FFFF_0000
}

fn resolve_deflect_target_with_fallback<'a>(
    world: &'a mut WorldChrMan,
    owner_bits: u64,
    player_pos: [f32; 3],
    attacker_bits: Option<u64>,
) -> Option<&'a mut ChrIns> {
    if let Some(bits) = attacker_bits
        && bits != 0
        && bits != u64::MAX
    {
        let handle = unsafe { std::ptr::read_unaligned((&bits as *const u64).cast::<FieldInsHandle>()) };
        if !handle.is_empty()
            && let Some(Some(chr_set)) = world.chr_sets.get_mut(handle.selector.container() as usize)
            && (handle.selector.index() as usize) < chr_set.capacity as usize
        {
            let entry = unsafe { chr_set.entries.add(handle.selector.index() as usize).as_ref() };
            if let Some(mut ptr) = entry.chr_ins
                && is_valid_user_ptr(ptr.as_ptr() as usize)
            {
                let chr_ptr = unsafe { ptr.as_mut() as *mut ChrIns };
                let chr = unsafe { &mut *chr_ptr };
                if chr.field_ins_handle == handle {
                    return Some(chr);
                }
            }
        }
    }
    find_nearest_hostile_mut(world, owner_bits, player_pos, 64.0)
}

fn find_nearest_hostile_mut<'a>(
    world: &'a mut WorldChrMan,
    owner_bits: u64,
    player_pos: [f32; 3],
    max_dist_sq: f32,
) -> Option<&'a mut ChrIns> {
    let mut best_ptr: Option<*mut ChrIns> = None;
    let mut best_d2 = max_dist_sq;
    for chr_set in world.chr_sets.iter_mut().flatten() {
        for idx in 0..chr_set.capacity as usize {
            let entry = unsafe { chr_set.entries.add(idx).as_ref() };
            let Some(mut ptr) = entry.chr_ins else {
                continue;
            };
            if !is_valid_user_ptr(ptr.as_ptr() as usize) {
                continue;
            }
            let chr = unsafe { ptr.as_ref() };
            let bits = unsafe {
                std::ptr::read_unaligned((&chr.field_ins_handle as *const FieldInsHandle).cast::<u64>())
            };
            if chr.field_ins_handle.is_empty()
                || bits == owner_bits
                || chr.team_type == 0
                || chr.npc_id == 1000
                || chr.modules.data.hp <= 0
                || chr.chr_flags1c5.death_flag()
                || chr.modules.super_armor.sa_durability_max <= 0.5
            {
                continue;
            }
            let p = chr.modules.physics.position;
            let dx = p.0 - player_pos[0];
            let dy = p.1 - player_pos[1];
            let dz = p.2 - player_pos[2];
            let d2 = dx * dx + dy * dy + dz * dz;
            if d2 <= best_d2 {
                best_d2 = d2;
                best_ptr = Some(unsafe { ptr.as_mut() as *mut ChrIns });
            }
        }
    }
    best_ptr.map(|p| unsafe { &mut *p })
}

fn sekiro_damage_filter(
    target_bits: u64,
    _target_addr: usize,
    attacker_bits: Option<u64>,
    _hp_before: i32,
    damage: i32,
) -> Option<i32> {
    if !ACTIVE.load(Ordering::Acquire) || damage <= 0 {
        return None;
    }
    let owner = OWNER_BITS.load(Ordering::Acquire);
    if owner == 0 {
        return None;
    }
    let flags = EMBER_FLAGS.load(Ordering::Acquire);
    let now = UPTIME_MS.load(Ordering::Acquire).max(1);

    // 1) 玩家受击：精准举防窗口（<= 260ms）内记录攻击者并标记精准弹刀
    if target_bits == owner && attacker_bits != Some(owner) {
        if let Some(abits) = attacker_bits {
            LAST_ATTACKER_BITS.store(abits, Ordering::Release);
            LAST_ATTACKER_AT_MS.store(now, Ordering::Release);
        }
        if (flags & BIT_CORE) != 0
            && GUARDING.load(Ordering::Acquire)
            && now.saturating_sub(GUARD_PRESSED_AT_MS.load(Ordering::Acquire)) <= DEFLECT_WINDOW_MS
        {
            DEFLECT_HIT_FLAG.store(true, Ordering::Release);
            if !HAS_NATIVE_HARDTEAR.load(Ordering::Acquire) {
                return Some(0);
            }
        }
        return None;
    }

    // 2) 玩家防反 / 处决命中：若持有「叮当！交锋的狂诗」且处于剑势窗口，消耗剑势层数增伤
    if attacker_bits == Some(owner)
        && target_bits != owner
        && (flags & BIT_RHAPSODY) != 0
        && now <= COUNTER_OR_CRIT_UNTIL_MS.load(Ordering::Acquire)
    {
        let latch_bonus = if now <= MOMENTUM_LATCH_UNTIL_MS.load(Ordering::Acquire) {
            u32::from(MOMENTUM_LATCH_BONUS.load(Ordering::Acquire))
        } else {
            0
        };
        let bonus = if latch_bonus > 0 {
            latch_bonus
        } else if now <= MOMENTUM_UNTIL_MS.load(Ordering::Acquire) {
            let stacks = MOMENTUM_STACKS.swap(0, Ordering::AcqRel);
            MOMENTUM_UNTIL_MS.store(0, Ordering::Release);
            let pct = momentum_bonus_pct(stacks);
            if pct > 0 {
                MOMENTUM_LATCH_BONUS.store(pct as u8, Ordering::Release);
                MOMENTUM_LATCH_UNTIL_MS.store(
                    now.saturating_add(MULTI_HIT_COUNTER_WINDOW_MS),
                    Ordering::Release,
                );
                hud::push_toast(
                    format!("叮当！交锋狂诗 · 斩断破绽 (+{pct}%)"),
                    [255, 204, 110],
                );
            }
            pct
        } else {
            0
        };
        if bonus > 0 {
            return Some(scale_momentum_damage(damage, bonus));
        }
    }

    None
}

fn disable_runtime_hooks() {
    ACTIVE.store(false, Ordering::Release);
    OWNER_BITS.store(0, Ordering::Release);
    EMBER_FLAGS.store(0, Ordering::Release);
    GUARDING.store(false, Ordering::Release);
    DEFLECT_HIT_FLAG.store(false, Ordering::Release);
    MOMENTUM_STACKS.store(0, Ordering::Release);
    MOMENTUM_UNTIL_MS.store(0, Ordering::Release);
    MOMENTUM_LATCH_BONUS.store(0, Ordering::Release);
    MOMENTUM_LATCH_UNTIL_MS.store(0, Ordering::Release);
    damage_hook::set_filter(None);
    hud::update(SekiroHudState::default());
}

fn read_ember_flags() -> u32 {
    let mut f = 0;
    if has_ember(ID_EMBER_CORE) {
        f |= BIT_CORE;
    }
    if has_ember(ID_EMBER_RHAPSODY) {
        f |= BIT_RHAPSODY;
    }
    if has_ember(ID_EMBER_DEATHBLOW) {
        f |= BIT_DEATHBLOW;
    }
    f
}

extern "C" fn hook_on_run_start(_ctx: *const TowerRunContext) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Ok(mut rt) = runtime_state().lock() {
            *rt = RuntimeState::default();
        }
        GUARD_PRESSED_AT_MS.store(0, Ordering::Release);
        LAST_ATTACKER_BITS.store(0, Ordering::Release);
        LAST_ATTACKER_AT_MS.store(0, Ordering::Release);
        COUNTER_OR_CRIT_UNTIL_MS.store(0, Ordering::Release);
        PENDING_EVENT_RUNES_DELTA.store(0, Ordering::Relaxed);
        disable_runtime_hooks();
    }));
}

extern "C" fn hook_on_room_enter(ctx: *const TowerRoomContext) {
    let Some(ctx) = (unsafe { ctx.as_ref() }) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(ev_id) = read_cstr(ctx.custom_event_id) else {
            return;
        };
        if ev_id != ID_EVENT_ASHINA_SCROLL {
            return;
        }
        let ev_key = event_node_key(ctx.snapshot.seed, ctx.snapshot.act, ctx.snapshot.node_id);
        let already_done = runtime_state()
            .lock()
            .ok()
            .is_some_and(|rt| rt.last_event_node.as_deref() == Some(ev_key.as_str()))
            || get_state_string(KEY_LAST_EVENT_NODE).as_deref() == Some(ev_key.as_str());
        if already_done {
            return;
        }
        if let Ok(mut rt) = runtime_state().lock() {
            rt.last_event_node = Some(ev_key.clone());
        }
        set_state_string(KEY_LAST_EVENT_NODE, &ev_key);

        if !has_ember(ID_EMBER_CORE) {
            grant_ember(ID_EMBER_CORE);
            hud::push_toast("苇名一心：悟得「犹豫，就会败北」", [255, 208, 108]);
            show_notice(
                "【苇名一心 · 残卷邀战】老剑圣挥袖授剑：习得传说余烬「犹豫，就会败北」！",
                4500,
            );
            return;
        }

        let unowned: Vec<(&str, &str)> = [
            (ID_EMBER_RHAPSODY, "叮当！交锋的狂诗"),
            (ID_EMBER_DEATHBLOW, "忍杀 · 血樱息吹"),
        ]
        .into_iter()
        .filter(|(id, _)| !has_ember(id))
        .collect();

        if let Some(&(pick_id, pick_name)) = unowned
            .get((ctx.snapshot.seed.wrapping_add(u64::from(ctx.snapshot.node_id)) as usize) % unowned.len().max(1))
        {
            grant_ember(pick_id);
            hud::push_toast(format!("苇名一心：赐予「{pick_name}」"), [255, 208, 108]);
            show_notice(
                &format!("【苇名一心 · 残卷邀战】剑风破空！获得剑道余烬「{pick_name}」！"),
                4500,
            );
        } else {
            PENDING_EVENT_RUNES_DELTA.fetch_add(EVENT_BONUS_RUNES, Ordering::Relaxed);
            hud::push_toast("苇名一心：剑道大成 +3,000 卢恩", [245, 214, 128]);
            show_notice(
                "【苇名一心 · 残卷邀战】三卷剑理皆已融会贯通，老剑圣掷下 3,000 卢恩赏金！",
                4500,
            );
        }
    }));
}

extern "C" fn hook_on_tick(ctx: *const TowerTickContext) {
    let Some(ctx) = (unsafe { ctx.as_ref() }) else {
        return;
    };
    UPTIME_MS.store(ctx.uptime_ms, Ordering::Relaxed);

    if ctx.snapshot.active == 0 {
        disable_runtime_hooks();
        return;
    }

    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Ok(world) = (unsafe { WorldChrMan::instance_mut() }) else {
            return;
        };
        let Some(player) = world.main_player.as_mut() else {
            disable_runtime_hooks();
            return;
        };
        let alive = !player.chr_ins.chr_flags1c5.death_flag() && player.chr_ins.modules.data.hp > 0;
        if !alive {
            ACTIVE.store(false, Ordering::Release);
            damage_hook::set_filter(None);
            return;
        }

        // 优先落盘事件房卢恩奖励（全职业通用）
        let ev_delta = PENDING_EVENT_RUNES_DELTA.swap(0, Ordering::AcqRel);
        if ev_delta != 0 {
            let pdata = unsafe { player.player_game_data.as_mut() };
            if ev_delta > 0 {
                pdata.rune_count = pdata.rune_count.saturating_add(ev_delta as u32).min(999_999_999);
            } else {
                pdata.rune_count = pdata.rune_count.saturating_sub(ev_delta.unsigned_abs());
            }
        }

        let flags = read_ember_flags();
        if flags == 0 {
            disable_runtime_hooks();
            return;
        }

        let has_core = (flags & BIT_CORE) != 0;
        let has_rhapsody = (flags & BIT_RHAPSODY) != 0;
        let has_deathblow = (flags & BIT_DEATHBLOW) != 0;

        // 1) 若持有「犹豫，就会败北」，常驻反弹硬露滴原生 SpEffect（每 1.5s 检查一次防止刷队列）
        if has_core
            && let Some(sp_id) = resolve_hardtear_speffect_id()
            && !player.chr_ins.special_effect.entries().any(|e| e.param_id == sp_id)
        {
            let should_apply = runtime_state().lock().is_ok_and(|mut rt| {
                if rt.last_hardtear_apply_ms == 0
                    || ctx.uptime_ms.saturating_sub(rt.last_hardtear_apply_ms) >= HARDTEAR_REAPPLY_MS
                {
                    rt.last_hardtear_apply_ms = ctx.uptime_ms.max(1);
                    true
                } else {
                    false
                }
            });
            if should_apply && let Some(api) = api_ref() {
                let _ = (api.apply_player_speffect)(sp_id);
            }
        }

        // 2) 读取动作与防御按键窗口
        let anim_id = current_anim(&player.chr_ins);
        let req = &player.chr_ins.modules.action_request;
        let guard_now = req.action_requests.guard();
        let raw_guard_press = req.new_action_presses.guard();
        let is_guard_hit = is_guard_hit_anim(anim_id);
        let is_guard_counter = is_guard_counter_anim(anim_id);
        let crit_now = player
            .chr_ins
            .modules
            .action_flag
            .action_modifiers_flags
            .invincible_during_throw_attacker()
            || unsafe {
                std::ptr::addr_of!(player.chr_ins.modules.throw.throw_node.throw_state)
                    .cast::<u32>()
                    .read()
            } == 3;

        if is_guard_counter || crit_now {
            COUNTER_OR_CRIT_UNTIL_MS.store(
                ctx.uptime_ms.saturating_add(COUNTER_OR_CRIT_LATCH_MS),
                Ordering::Release,
            );
        }

        let player_pos = {
            let p = player.chr_ins.modules.physics.position;
            [p.0, p.1, p.2]
        };
        let owner_bits = unsafe {
            std::ptr::read_unaligned((&player.chr_ins.field_ins_handle as *const FieldInsHandle).cast::<u64>())
        };
        OWNER_BITS.store(owner_bits, Ordering::Release);
        EMBER_FLAGS.store(flags, Ordering::Release);
        GUARDING.store(guard_now, Ordering::Release);

        let cur_stamina = player.chr_ins.modules.data.stamina;
        let (trigger_deflect, trigger_deathblow) = {
            let Ok(mut rt) = runtime_state().lock() else {
                return;
            };
            let guard_pressed = raw_guard_press || (guard_now && !rt.prev_guard);
            if guard_pressed {
                GUARD_PRESSED_AT_MS.store(ctx.uptime_ms.max(1), Ordering::Release);
            }
            let pressed_at = GUARD_PRESSED_AT_MS.load(Ordering::Acquire);
            let within_window =
                pressed_at != 0 && ctx.uptime_ms.saturating_sub(pressed_at) <= DEFLECT_WINDOW_MS;

            let hit_flag = DEFLECT_HIT_FLAG.swap(false, Ordering::AcqRel);
            let guard_hit_edge = is_guard_hit && anim_id != rt.last_anim;
            let stamina_blocked =
                guard_now && cur_stamina < rt.prev_stamina && !is_guard_counter && !crit_now;

            let deflect = has_core
                && ctx.snapshot.in_combat != 0
                && within_window
                && (hit_flag || guard_hit_edge || stamina_blocked)
                && (rt.last_deflect_ms == 0
                    || ctx.uptime_ms.saturating_sub(rt.last_deflect_ms) >= DEFLECT_DEBOUNCE_MS);
            if deflect {
                rt.last_deflect_ms = ctx.uptime_ms.max(1);
            }

            let deathblow = has_deathblow
                && !rt.prev_crit
                && crit_now
                && (rt.last_deathblow_ms == 0
                    || ctx.uptime_ms.saturating_sub(rt.last_deathblow_ms) >= DEATHBLOW_COOLDOWN_MS);
            if deathblow {
                rt.last_deathblow_ms = ctx.uptime_ms.max(1);
            }

            rt.prev_guard = guard_now;
            rt.prev_stamina = cur_stamina;
            rt.prev_crit = crit_now;
            rt.last_anim = anim_id;
            (deflect, deathblow)
        };

        // 3) 忍杀 · 血樱息吹：致命一击处决触发回复
        if trigger_deathblow {
            let v = &mut player.chr_ins.modules.data;
            let heal = deathblow_heal_amount(v.max_hp);
            v.hp = (v.hp + heal).min(v.max_hp);
            v.stamina = (v.stamina + 25).min(v.max_stamina);
            v.fp = (v.fp + 15).min(v.max_fp);
            hud::push_toast("忍杀 · 血樱息吹！+15%HP · +25精 · +15蓝", [238, 114, 128]);
        }

        // 4) 精准弹刀：回复精力 + 叠剑势 + 反削攻击者韧性（保持 >= 0.5 待防反/终结）
        if trigger_deflect {
            let v = &mut player.chr_ins.modules.data;
            v.stamina = (v.stamina + DEFLECT_STAMINA_RESTORE).min(v.max_stamina);

            let new_stacks = if has_rhapsody {
                let s = MOMENTUM_STACKS.load(Ordering::Acquire).saturating_add(1).min(5);
                MOMENTUM_STACKS.store(s, Ordering::Release);
                MOMENTUM_UNTIL_MS.store(
                    ctx.uptime_ms.saturating_add(MOMENTUM_DURATION_MS),
                    Ordering::Release,
                );
                s
            } else {
                0
            };

            let attacker_bits = LAST_ATTACKER_BITS.load(Ordering::Acquire);
            let attacker_fresh = ctx.uptime_ms.saturating_sub(LAST_ATTACKER_AT_MS.load(Ordering::Acquire)) <= 350;
            let enemy_opt = resolve_deflect_target_with_fallback(
                world,
                owner_bits,
                player_pos,
                (attacker_fresh && attacker_bits != 0).then_some(attacker_bits),
            );

            let shred_applied = if let Some(enemy) = enemy_opt {
                let sa = &mut enemy.modules.super_armor;
                let (next_poise, delta) =
                    apply_poise_shred(sa.sa_durability, sa.sa_durability_max, has_rhapsody);
                if delta > 0.0 {
                    sa.sa_durability = next_poise;
                }
                delta.round() as i32
            } else {
                0
            };

            if has_rhapsody && shred_applied > 0 {
                hud::push_toast(
                    format!("铛！交锋狂诗 ×{new_stacks} · 破势 -{shred_applied}"),
                    [255, 208, 108],
                );
            } else if shred_applied > 0 {
                hud::push_toast(
                    format!("铛！犹豫就会败北 · 破势 -{shred_applied}"),
                    [248, 214, 128],
                );
            } else {
                hud::push_toast("铛！精准弹刀 · 回精 +18", [248, 214, 128]);
            }
        }

        // 清空过期剑势层数
        let until_ms = MOMENTUM_UNTIL_MS.load(Ordering::Acquire);
        let rem_ms = until_ms.saturating_sub(ctx.uptime_ms);
        if until_ms != 0 && rem_ms == 0 {
            MOMENTUM_STACKS.store(0, Ordering::Release);
            MOMENTUM_UNTIL_MS.store(0, Ordering::Release);
        }

        let hook_ok = HOOK_INSTALLED.load(Ordering::Acquire);
        if hook_ok {
            ACTIVE.store(true, Ordering::Release);
            damage_hook::set_filter(Some(sekiro_damage_filter));
        }

        let fe_visible = unsafe { CSFeManImp::instance() }
            .ok()
            .is_none_or(|fe| fe.hud_state != CSFeManHudState::HideAll);

        let temp_trial = has_core && get_state_string(KEY_TEMP_CORE).as_deref() == Some("1");

        hud::update(SekiroHudState {
            visible: fe_visible,
            has_core,
            has_rhapsody,
            has_deathblow,
            temp_trial,
            native_hardtear: HAS_NATIVE_HARDTEAR.load(Ordering::Relaxed),
            momentum_stacks: MOMENTUM_STACKS.load(Ordering::Relaxed),
            momentum_rem_tenths: ((rem_ms + 99) / 100).min(u64::from(u16::MAX)) as u16,
            hook_active: hook_ok,
        });
    }));
}

#[unsafe(no_mangle)]
pub extern "C" fn erdtree_tower_plugin_init(api: *const TowerPluginApiV1) -> i32 {
    let Some(api_ref) = (unsafe { api.as_ref() }) else {
        return TOWER_ERR_INVALID_ARG;
    };
    const BASE_V1_SIZE: usize = std::mem::offset_of!(TowerPluginApiV1, register_image);
    const ART_V1_SIZE: usize =
        std::mem::offset_of!(TowerPluginApiV1, set_class_art) + std::mem::size_of::<usize>();

    if api_ref.api_version != API_VERSION || (api_ref.struct_size as usize) < BASE_V1_SIZE {
        return TOWER_ERR_INVALID_ARG;
    }

    let desc = TowerModDesc {
        id: c"tyh050828.sekiro".as_ptr(),
        version: c"1.0.1".as_ptr(),
        name: c"只狼弹刀余烬包（苇名剑道）".as_ptr(),
        author: c"蓝波大人".as_ptr(),
        scope: SCOPE_GAMEPLAY,
    };
    let handle = (api_ref.register_mod)(&desc);
    if handle < 0 {
        return handle;
    }
    HOST_API.store(api as usize, Ordering::Release);
    MOD_HANDLE.store(handle, Ordering::Release);

    // class_mask = 0xFF 全职业通用余烬池
    let embers = [
        TowerEmberDef {
            id: c"tyh050828.sekiro:hesitation_is_defeat".as_ptr(),
            name: c"犹豫，就会败北".as_ptr(),
            effect: c"常驻「反弹硬露滴」精准弹刀(双手持刃亦能格剑生火)\n举防0.26s内迎击：反削敌方10%韧性(单次≤15,保底0.5一击破防)\n并立即回复 18 点精力，连段打铁绝不退步！".as_ptr(),
            quality: 3,
            class_mask: 0xFF,
            weight: 85,
        },
        TowerEmberDef {
            id: c"tyh050828.sekiro:clash_rhapsody".as_ptr(),
            name: c"叮当！交锋的狂诗".as_ptr(),
            effect: c"精准弹刀叠加「剑势」（最高 5 层，持续 6 秒）\n下记防反或致命一击每层额外 +8% 伤害（最高 +40%）\n弹刀反削韧性提升至 15%（单次上限 22 点）".as_ptr(),
            quality: 2,
            class_mask: 0xFF,
            weight: 65,
        },
        TowerEmberDef {
            id: c"tyh050828.sekiro:shinobi_deathblow".as_ptr(),
            name: c"忍杀 · 血樱息吹".as_ptr(),
            effect: c"以致命一击贯心处决时，绽放忍杀息吹\n立即回复 15% 最大生命、25 精力与 15 专注（2s CD）\n刀光落处，愈战愈勇！".as_ptr(),
            quality: 2,
            class_mask: 0xFF,
            weight: 60,
        },
    ];
    for e in &embers {
        let _ = (api_ref.register_ember)(handle, e);
    }

    // 兼容 v143+ / v145 宿主的自定义余烬图标接口
    if (api_ref.struct_size as usize) >= ART_V1_SIZE
        && let (Some(reg_img), Some(set_ember)) = (api_ref.register_image, api_ref.set_ember_icon)
        && reg_img(
            handle,
            c"tyh050828.sekiro:icon_blade".as_ptr(),
            EMBER_ICON_SEKIRO.as_ptr(),
            160,
            160,
        ) == TOWER_OK
    {
        for id in [
            c"tyh050828.sekiro:hesitation_is_defeat".as_ptr(),
            c"tyh050828.sekiro:clash_rhapsody".as_ptr(),
            c"tyh050828.sekiro:shinobi_deathblow".as_ptr(),
        ] {
            let _ = set_ember(handle, id, c"tyh050828.sekiro:icon_blade".as_ptr());
        }
    }

    let event = TowerEventDef {
        id: c"tyh050828.sekiro:ashina_scroll".as_ptr(),
        title: c"苇名一心 · 残卷邀战".as_ptr(),
        desc: c"泛黄剑谱在风中翻页，老剑圣低笑响起：未悟弹刀者直授「犹豫，就会败北」；已悟者赐剑道余烬，皆通则赏 3,000 卢恩"
            .as_ptr(),
        weight: 55,
        min_act: 1,
    };
    let _ = (api_ref.register_event)(handle, &event);

    let hooks = TowerHooksV1 {
        on_tick: Some(hook_on_tick),
        on_run_start: Some(hook_on_run_start),
        on_room_enter: Some(hook_on_room_enter),
        on_room_clear: None,
        on_damage_hit: None,
        on_player_dodge: None,
    };
    let rc = (api_ref.register_hooks)(handle, &hooks);
    if rc < 0 {
        return rc;
    }

    match unsafe { damage_hook::install() } {
        Ok(()) => {
            HOOK_INSTALLED.store(true, Ordering::Release);
            emit_log("loaded sekiro deflect v1.0.1 (Ashina embers + before_hp deflect hook ready)");
        }
        Err(e) => {
            HOOK_INSTALLED.store(false, Ordering::Release);
            emit_log(format!("loaded sekiro deflect v1.0.1 safe fallback: {e}"));
        }
    }

    hud::start();
    TOWER_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_sdk_id(id: &str) -> bool {
        (2..=64).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-' | b':'))
            && !id.starts_with(['.', '_', '-', ':'])
            && !id.ends_with(['.', '_', '-', ':'])
    }

    #[test]
    fn sdk_ids_assets_and_manifest_match_host_validation() {
        assert!(valid_sdk_id("tyh050828.sekiro"));
        assert!(!"tyh050828.sekiro".contains(':'));
        for id in [
            "tyh050828.sekiro:icon_blade",
            ID_EVENT_ASHINA_SCROLL,
            KEY_LAST_EVENT_NODE,
            KEY_TEMP_CORE,
        ]
        .into_iter()
        .chain(ALL_EMBER_IDS)
        {
            assert!(valid_sdk_id(id), "invalid id: {id}");
            assert!(id.contains(':'), "missing colon in {id}");
        }
        assert_eq!(EMBER_ICON_SEKIRO.len(), 160 * 160 * 4);

        let manifest = include_str!("../erdtree-tower-mod.json");
        assert!(manifest.contains("\"author\": \"蓝波大人\""));
        assert!(manifest.contains("\"asset\": \"sekiro_deflect_plugin.dll\""));
        assert!(manifest.contains("\"scope\": \"gameplay\""));
        assert!(manifest.contains("\"version\": \"1.0.1\""));
    }

    #[test]
    fn deflect_poise_shred_respects_caps_and_floor() {
        // Base ember: 10%, clamped to [1.0, 15.0]
        assert_eq!(deflect_poise_shred(80.0, false), 8.0);
        assert_eq!(deflect_poise_shred(200.0, false), 15.0);
        assert_eq!(deflect_poise_shred(5.0, false), 1.0);
        // Rhapsody ember: 15%, clamped to [1.0, 22.0]
        assert_eq!(deflect_poise_shred(100.0, true), 15.0);
        assert_eq!(deflect_poise_shred(200.0, true), 22.0);

        // Keeps at least 0.5 poise so counter/light attack triggers stance break
        assert_eq!(apply_poise_shred(5.0, 80.0, false), (0.5, 4.5));
        assert_eq!(apply_poise_shred(0.5, 80.0, false), (0.5, 0.0));
        assert_eq!(apply_poise_shred(80.0, 80.0, true), (68.0, 12.0));
    }

    #[test]
    fn momentum_and_deathblow_and_event_key_stay_bounded() {
        assert_eq!(momentum_bonus_pct(0), 0);
        assert_eq!(momentum_bonus_pct(3), 24);
        assert_eq!(momentum_bonus_pct(5), 40);
        assert_eq!(momentum_bonus_pct(99), 40);

        assert_eq!(scale_momentum_damage(1_000, 40), 1_400);
        assert_eq!(scale_momentum_damage(0, 40), 0);

        assert_eq!(deathblow_heal_amount(1_000), 150);
        assert_eq!(deathblow_heal_amount(1), 1);

        assert_eq!(event_node_key(999, 2, 7), "999:2:7");
    }

    #[test]
    fn event_notices_avoid_warning_keywords() {
        let forbidden = ["等待", "正在", "失败", "超时", "拒绝", "上限", "不足", "错误"];
        let notices = [
            "【苇名一心 · 残卷邀战】老剑圣挥袖授剑：习得传说余烬「犹豫，就会败北」！",
            "【苇名一心 · 残卷邀战】剑风破空！获得剑道余烬「叮当！交锋的狂诗」！",
            "【苇名一心 · 残卷邀战】三卷剑理皆已融会贯通，老剑圣掷下 3,000 卢恩赏金！",
        ];
        for n in notices {
            for kw in forbidden {
                assert!(!n.contains(kw), "notice `{n}` contains `{kw}`");
            }
        }
    }
}
