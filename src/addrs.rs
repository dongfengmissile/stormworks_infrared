//! Runtime-resolved `stormworks64.exe` RVAs for `stormworks_infrared`.
//!
//! Resolves everything once at startup from RTTI vtables, OpenGL IAT/GLEW slots,
//! a single-pass masked AOB batch scan, and call-site / RIP-relative / `.pdata`
//! extraction. Individual missing symbols degrade only their own feature instead
//! of breaking the whole plugin.

use std::time::Instant;

use crate::resolve::{parse_sig, PeImage};

#[derive(Debug, Default)]
pub struct Resolved {
    pub resolve_ms: u64,
    pub total: usize,
    pub found: usize,
    pub missing: Vec<&'static str>,

    // RTTI vtables
    pub camera_vtable: Option<usize>,
    pub lua_script_vtable: Option<usize>,
    pub lua_block_vtable: Option<usize>,
    pub out_video_node_vtable: Option<usize>,
    pub bridge_video_in_vtable: Option<usize>,
    pub video_switchbox_vtable: Option<usize>,
    pub group_vtable: Option<usize>,
    pub mc_comp_vtable: Option<usize>,
    pub mc_input_slot_vtable: Option<usize>,
    pub weapon_vtable: Option<usize>,

    // RTTI vtable methods
    pub lua_screen_init: Option<usize>,
    pub rocket_tick: Option<usize>,
    pub jet_tick: Option<usize>,
    pub preset_engine_tick: Option<usize>,
    pub modular_engine_tick: Option<usize>,
    pub water_tick: Option<usize>,
    pub steam_tick: Option<usize>,

    // OpenGL IAT slots
    pub gl_draw_elements: Option<usize>,
    pub gl_viewport: Option<usize>,
    pub gl_bind_texture: Option<usize>,

    // GLEW function-pointer slots
    pub gl_uniform_matrix4fv: Option<usize>,
    pub gl_bind_framebuffer: Option<usize>,
    pub gl_use_program: Option<usize>,
    pub gl_uniform1f: Option<usize>,
    pub gl_uniform3f: Option<usize>,
    pub gl_bind_buffer: Option<usize>,
    pub gl_active_texture: Option<usize>,
    pub gl_bind_vertex_array: Option<usize>,

    // AOB-resolved functions
    pub component_lua_registrar: Option<usize>,
    pub temperature: Option<usize>,
    pub fires_build: Option<usize>,
    pub scene_tick: Option<usize>,
    pub sun_update: Option<usize>,
    pub sunrot: Option<usize>,
    pub frame_uniforms: Option<usize>,
    pub explosion_push: Option<usize>,
    pub projectile_impact: Option<usize>,
    pub exhaust_update: Option<usize>,
    pub tonemap: Option<usize>,
    pub tonemap_quad: Option<usize>,
    pub raycast: Option<usize>,
    pub arg_slot: Option<usize>,
    pub push_string: Option<usize>,
    pub rawseti: Option<usize>,
    pub create_table: Option<usize>,
    pub string_alloc: Option<usize>,

    // Derived symbols
    pub settings: Option<usize>,
    pub base_temp: Option<usize>,
    pub string_fill: Option<usize>,
    pub register_table: Option<usize>,
    pub tonemap_quad_end: Option<usize>,
}

/// Ordered masked AOB table scanned in a single pass over `.text`.
const AOB_SPECS: &[(&str, &str)] = &[
    ("arg_slot", "4C 8B 49 20 4C 8B C1 85 D2 7E 18 48 63 C2 48 C1 E0 04 49 03 01 48 3B 41 10 72 07 48 8D 05 ?? ?? ?? ?? C3 B9 D8 B9 F0 FF"),
    ("component_lua_registrar", "48 89 5C 24 10 48 89 74 24 18 55 57 41 56 48 8D AC 24 50 FC FF FF 48 81 EC B0 04 00 00 48 8B 05"),
    ("create_table", "40 53 48 83 EC 20 48 8B 59 18 33 D2 44 8D 4A 38 44 8D 42 05 E8 ?? ?? ?? ?? 0F B6 4B 54 80 E1 03"),
    ("exhaust_update", "48 8B C4 48 89 58 18 4C 89 48 20 55 56 57 41 54 41 55 41 56 41 57 48 81 EC E0 00 00 00 0F 29 70"),
    ("explosion_push", "40 57 48 83 EC 40 80 3D ?? ?? ?? ?? 00 48 8B FA 0F 29 74 24 30 0F 28 F3 0F 29 7C 24 20 0F 28 FA"),
    ("fires_build", "48 8B C4 48 89 58 08 48 89 70 18 48 89 78 20 55 41 54 41 55 41 56 41 57 48 8D 6C 24 A0 48 81 EC 60 01 00 00 0F 29 70 C8"),
    ("frame_uniforms", "40 55 53 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 98 78 FF FF B8 88 88 00 00 E8 ?? ?? ?? ?? 48"),
    ("game_settings_ctor", "40 53 48 83 EC 20 48 8D 1D ?? ?? ?? ?? 48 89 5C 24 38"),
    ("projectile_impact", "48 89 5C 24 08 48 89 6C 24 10 48 89 74 24 18 57 41 54 41 55 41 56 41 57 48 81 EC 80 00 00 00 F2"),
    ("push_string", "48 89 5C 24 08 57 48 83 EC 20 48 8B FA 48 8B D9 48 85 D2 75 09 48 8B 41 10 89 50 08 EB 1A E8 ?? ?? ?? ?? 48 8B 53 10 48 8D 78 18"),
    ("rawseti", "40 53 48 83 EC 30 4D 8B D0 48 8B D9 E8 ?? ?? ?? ?? 4C 8B D8 83 78 08 45 74 04 33 D2"),
    ("raycast", "48 8B C4 48 89 58 10 55 56 57 48 8D 68 A8 48 81 EC 40 01 00 00"),
    ("scene_tick", "48 8B C4 55 53 56 57 41 54 41 55 41 56 41 57 48 8D A8 78 FD FF FF 48 81 EC 78 03 00 00 0F 29 70"),
    ("settings_tls_getter", "48 83 EC 28 BA 04 00 00 00 65 48 8B 04 25 58 00 00 00 48 8B 08 8B 04 0A 39 05 ?? ?? ?? ?? 7E 33"),
    ("string_alloc", "48 89 5C 24 18 56 48 83 EC 20 BB 20 00 00 00 48 8B F1"),
    ("sun_update", "48 8B C4 55 53 56 57 41 54 41 56 41 57 48 8D 6C 24 B0 48 81 EC 50 01 00 00 0F 29 70 B8 0F 29 78"),
    ("sunrot", "48 8B C4 48 89 58 08 55 56 57 41 56 41 57 48 8D 68 C8 48 81 EC 10 01 00 00 0F 29 70 C8 0F 29 78 B8"),
    ("temperature", "48 8B C4 48 89 58 10 48 89 68 18 48 89 70 20 57 41 54 41 55 41 56 41 57 48 81 EC B0 00 00 00 0F 29 70 C8 4D 8B D0"),
    ("tonemap", "48 89 5C 24 08 48 89 6C 24 10 48 89 74 24 18 57 41 56 41 57 48 83 EC 50 48 8B 79 08 48 8B F1 0F 29 7C 24 40 4D 8B F0"),
    ("tonemap_quad", "48 89 5C 24 18 48 89 6C 24 20 41 55 41 56 41 57 48 83 EC 30 48 8B E9 4D 8B F1 33 C9 49 8B D8 4C 8B EA"),
];

/// Resolves every game address from `pe` (live module or raw file on disk).
pub fn resolve_all(pe: &PeImage) -> Resolved {
    let t0 = Instant::now();
    let mut r = Resolved::default();
    let mut record = |name: &'static str, v: Option<usize>| -> Option<usize> {
        r.total += 1;
        if v.is_some() {
            r.found += 1;
        } else {
            r.missing.push(name);
        }
        v
    };

    // 1. RTTI vtables
    r.camera_vtable = record("camera_vtable", pe.find_vtable(b".?AUc_scene_vehicle_component_camera@@", 0));
    let vt_lua_script = pe.find_vtable(b".?AUc_microprocessor_lua_script@@", 0);
    r.lua_script_vtable = record("lua_script_vtable", vt_lua_script);
    r.lua_block_vtable = record("lua_block_vtable", pe.find_vtable(b".?AUc_microprocessor_component_lua_script@@", 0));
    r.out_video_node_vtable = record("out_video_node_vtable", pe.find_vtable(b".?AUc_microprocessor_logic_node_output_video@@", 0));
    r.bridge_video_in_vtable = record("bridge_video_in_vtable", pe.find_vtable(b".?AUc_microprocessor_component_bridge_video_input@@", 0));
    r.video_switchbox_vtable = record("video_switchbox_vtable", pe.find_vtable(b".?AUc_microprocessor_component_video_switchbox@@", 0));
    r.group_vtable = record("group_vtable", pe.find_vtable(b".?AUc_microprocessor_component_group@@", 0));
    r.mc_comp_vtable = record("mc_comp_vtable", pe.find_vtable(b".?AUc_scene_vehicle_component_microprocessor@@", 0));
    r.mc_input_slot_vtable = record("mc_input_slot_vtable", pe.find_vtable(b".?AUc_vehicle_logic_slot_input_video@@", 0));
    r.weapon_vtable = record("weapon_vtable", pe.find_vtable(b".?AUc_scene_vehicle_component_weapon@@", 0));

    // 2. RTTI vtable methods
    r.lua_screen_init = record("lua_screen_init", vt_lua_script.and_then(|v| pe.vtable_slot(v, 3)));
    r.rocket_tick = record(
        "rocket_tick",
        pe.find_vtable(b".?AUc_scene_vehicle_component_solid_rocket@@", 0)
            .and_then(|v| pe.vtable_slot(v, 105)),
    );
    r.jet_tick = record(
        "jet_tick",
        pe.find_vtable(b".?AUc_scene_vehicle_component_jet_engine@@", 0)
            .and_then(|v| pe.vtable_slot(v, 105)),
    );
    r.preset_engine_tick = record(
        "preset_engine_tick",
        pe.find_vtable(b".?AUc_scene_vehicle_component_engine@@", 0)
            .and_then(|v| pe.vtable_slot(v, 105)),
    );
    r.modular_engine_tick = record(
        "modular_engine_tick",
        pe.find_vtable(b".?AUc_scene_vehicle_component_modular_engine@@", 0)
            .and_then(|v| pe.vtable_slot(v, 105)),
    );
    r.water_tick = record(
        "water_tick",
        pe.find_vtable(b".?AUc_scene_vehicle_component_water@@", 0)
            .and_then(|v| pe.vtable_slot(v, 105)),
    );
    r.steam_tick = record(
        "steam_tick",
        pe.find_vtable(b".?AUc_scene_vehicle_component_steam@@", 0)
            .and_then(|v| pe.vtable_slot(v, 105)),
    );

    // 3. OpenGL IAT slots
    r.gl_draw_elements = record("gl_draw_elements", pe.find_iat_slot(b"opengl32.dll", b"glDrawElements"));
    r.gl_viewport = record("gl_viewport", pe.find_iat_slot(b"opengl32.dll", b"glViewport"));
    r.gl_bind_texture = record("gl_bind_texture", pe.find_iat_slot(b"opengl32.dll", b"glBindTexture"));

    // 4. GLEW function-pointer slots
    r.gl_uniform_matrix4fv = record("gl_uniform_matrix4fv", pe.find_glew_slot(b"glUniformMatrix4fv"));
    r.gl_bind_framebuffer = record("gl_bind_framebuffer", pe.find_glew_slot(b"glBindFramebuffer"));
    r.gl_use_program = record("gl_use_program", pe.find_glew_slot(b"glUseProgram"));
    r.gl_uniform1f = record("gl_uniform1f", pe.find_glew_slot(b"glUniform1f"));
    r.gl_uniform3f = record("gl_uniform3f", pe.find_glew_slot(b"glUniform3f"));
    r.gl_bind_buffer = record("gl_bind_buffer", pe.find_glew_slot(b"glBindBuffer"));
    r.gl_active_texture = record("gl_active_texture", pe.find_glew_slot(b"glActiveTexture"));
    r.gl_bind_vertex_array = record("gl_bind_vertex_array", pe.find_glew_slot(b"glBindVertexArray"));

    // 5. Single-pass masked AOB batch scan across `.text`
    let parsed: Vec<Vec<Option<u8>>> = AOB_SPECS.iter().map(|(_, s)| parse_sig(s)).collect();
    let hits = pe.find_batch(&parsed);
    let idx_of = |name: &str| AOB_SPECS.iter().position(|(n, _)| *n == name).unwrap();
    let uniq = |name: &'static str, record: &mut dyn FnMut(&'static str, Option<usize>) -> Option<usize>| -> Option<usize> {
        let h = &hits[idx_of(name)];
        let v = (h.len() == 1).then(|| h[0]);
        record(name, v)
    };

    r.component_lua_registrar = uniq("component_lua_registrar", &mut record);
    r.temperature = uniq("temperature", &mut record);
    r.fires_build = uniq("fires_build", &mut record);
    r.scene_tick = uniq("scene_tick", &mut record);
    r.sun_update = uniq("sun_update", &mut record);
    r.sunrot = uniq("sunrot", &mut record);
    r.frame_uniforms = uniq("frame_uniforms", &mut record);
    r.explosion_push = uniq("explosion_push", &mut record);
    r.projectile_impact = uniq("projectile_impact", &mut record);
    r.exhaust_update = uniq("exhaust_update", &mut record);
    r.tonemap = uniq("tonemap", &mut record);
    r.tonemap_quad = uniq("tonemap_quad", &mut record);
    r.raycast = uniq("raycast", &mut record);
    r.arg_slot = uniq("arg_slot", &mut record);
    r.push_string = uniq("push_string", &mut record);
    r.rawseti = uniq("rawseti", &mut record);
    r.create_table = uniq("create_table", &mut record);
    r.string_alloc = uniq("string_alloc", &mut record);

    // 6. Derived symbols
    let gs_ctor = &hits[idx_of("game_settings_ctor")];
    let game_settings = (gs_ctor.len() == 1).then(|| gs_ctor[0]).and_then(|f| {
        (pe.rva_bytes(f + 6, 3) == Some(&[0x48, 0x8D, 0x1D]))
            .then(|| pe.rip_target(f + 9))
            .flatten()
            .filter(|&a| pe.in_section(b".data", a))
    });
    let settings = game_settings.and_then(|gs_global| {
        let lea_rax = parse_sig("48 8D 05");
        let cands: Vec<usize> = hits[idx_of("settings_tls_getter")]
            .iter()
            .copied()
            .filter(|&cand| {
                pe.find_in_range(cand, 0x60, &lea_rax)
                    .into_iter()
                    .any(|ins| pe.rip_target(ins + 3) == Some(gs_global))
            })
            .collect();
        (cands.len() == 1).then(|| cands[0])
    });
    r.settings = record("settings", settings);

    let base_temp = r.temperature.and_then(|t| pe.find_calls(t, 0x100).first().map(|&(_, tgt)| tgt));
    r.base_temp = record("base_temp", base_temp);

    let (string_fill, register_table) = match (r.lua_screen_init, r.string_alloc) {
        (Some(si), Some(sa)) => {
            let calls = pe.find_calls(si, 0x600);
            if let Some(pos) = calls.iter().position(|&(_, tgt)| tgt == sa) {
                (
                    calls.get(pos + 1).map(|&(_, tgt)| tgt),
                    calls.get(pos + 2).map(|&(_, tgt)| tgt),
                )
            } else {
                (None, None)
            }
        }
        _ => (None, None),
    };
    r.string_fill = record("string_fill", string_fill);
    r.register_table = record("register_table", register_table);

    let tonemap_quad_end = match (r.tonemap_quad, r.gl_draw_elements) {
        (Some(tq), Some(gl_de)) => pe.pdata_contiguous_end(tq).filter(|&end| {
            end > tq && !pe.find_indirect_calls_to(tq, end - tq, gl_de).is_empty()
        }),
        _ => None,
    };
    r.tonemap_quad_end = record("tonemap_quad_end", tonemap_quad_end);

    r.resolve_ms = t0.elapsed().as_millis() as u64;
    r
}

#[cfg(windows)]
pub fn get() -> &'static Resolved {
    static CACHE: std::sync::OnceLock<Resolved> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        // Read the clean on-disk executable image first so hooks placed by sibling plugins
        // (e.g. MinHook `E9` jumps) never obscure function prologues during AOB scanning.
        let r = std::env::current_exe()
            .ok()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| PeImage::from_file(&bytes).map(|pe| resolve_all(&pe)))
            .unwrap_or_else(|| {
                let base = crate::state::MODULE_BASE.load(std::sync::atomic::Ordering::Relaxed);
                if base != 0 {
                    unsafe { PeImage::from_loaded(base) }.map(|pe| resolve_all(&pe)).unwrap_or_default()
                } else {
                    Resolved::default()
                }
            });
        if r.missing.is_empty() {
            crate::logging::log_line(&format!(
                "resolver: {}/{} game addresses resolved in {} ms",
                r.found, r.total, r.resolve_ms
            ));
        } else {
            crate::logging::log_line(&format!(
                "resolver: {}/{} game addresses resolved in {} ms; missing: {:?}",
                r.found, r.total, r.resolve_ms, r.missing
            ));
        }
        r
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_against_exe_if_provided() {
        let Ok(path) = std::env::var("STORMWORKS_EXE") else { return };
        let data = std::fs::read(&path).expect("read STORMWORKS_EXE");
        let pe = PeImage::from_file(&data).expect("parse PE64");
        let r = resolve_all(&pe);
        eprintln!("resolved {}/{} in {} ms, missing: {:?}", r.found, r.total, r.resolve_ms, r.missing);
        assert_eq!(r.total, 51);
        assert!(r.missing.is_empty(), "missing symbols: {:?}", r.missing);

        // RTTI vtables
        assert_eq!(r.camera_vtable, Some(0xc14420));
        assert_eq!(r.lua_script_vtable, Some(0xc306b0));
        assert_eq!(r.lua_block_vtable, Some(0xc53460));
        assert_eq!(r.out_video_node_vtable, Some(0xc71710));
        assert_eq!(r.bridge_video_in_vtable, Some(0xbae3e0));
        assert_eq!(r.video_switchbox_vtable, Some(0xc42e70));
        assert_eq!(r.group_vtable, Some(0xc03f60));
        assert_eq!(r.mc_comp_vtable, Some(0xc44c80));
        assert_eq!(r.mc_input_slot_vtable, Some(0xc409d0));
        assert_eq!(r.weapon_vtable, Some(0xc6c5f0));

        // RTTI vtable methods
        assert_eq!(r.lua_screen_init, Some(0x348ce0));
        assert_eq!(r.rocket_tick, Some(0x49aff0));
        assert_eq!(r.jet_tick, Some(0x3b53f0));
        assert_eq!(r.preset_engine_tick, Some(0x3b01a0));
        assert_eq!(r.modular_engine_tick, Some(0x4ad060));
        assert_eq!(r.water_tick, Some(0x4532c0));
        assert_eq!(r.steam_tick, Some(0x470580));

        // OpenGL IAT & GLEW slots
        assert_eq!(r.gl_draw_elements, Some(0xb49680));
        assert_eq!(r.gl_viewport, Some(0xb49698));
        assert_eq!(r.gl_bind_texture, Some(0xb496c0));
        assert_eq!(r.gl_uniform_matrix4fv, Some(0xdb9138));
        assert_eq!(r.gl_bind_framebuffer, Some(0xdbb558));
        assert_eq!(r.gl_use_program, Some(0xdb9150));
        assert_eq!(r.gl_uniform1f, Some(0xdb8f78));
        assert_eq!(r.gl_uniform3f, Some(0xdb9038));
        assert_eq!(r.gl_bind_buffer, Some(0xdbe2a8));
        assert_eq!(r.gl_active_texture, Some(0xdbd720));
        assert_eq!(r.gl_bind_vertex_array, Some(0xdbd140));

        // AOB & derived
        assert_eq!(r.component_lua_registrar, Some(0x390880));
        assert_eq!(r.temperature, Some(0x373880));
        assert_eq!(r.fires_build, Some(0x36de30));
        assert_eq!(r.scene_tick, Some(0x64ced0));
        assert_eq!(r.sun_update, Some(0x6472f0));
        assert_eq!(r.sunrot, Some(0x322730));
        assert_eq!(r.frame_uniforms, Some(0x71f2d0));
        assert_eq!(r.explosion_push, Some(0x369d90));
        assert_eq!(r.projectile_impact, Some(0x5f72d0));
        assert_eq!(r.exhaust_update, Some(0x366730));
        assert_eq!(r.tonemap, Some(0x6ef740));
        assert_eq!(r.tonemap_quad, Some(0x6ef980));
        assert_eq!(r.tonemap_quad_end, Some(0x6efb1f));
        assert_eq!(r.raycast, Some(0x1abd80));
        assert_eq!(r.arg_slot, Some(0x9de20));
        assert_eq!(r.push_string, Some(0x9e460));
        assert_eq!(r.rawseti, Some(0x9ea70));
        assert_eq!(r.create_table, Some(0xc0d30));
        assert_eq!(r.string_alloc, Some(0x184cc0));
        assert_eq!(r.string_fill, Some(0xa50460));
        assert_eq!(r.register_table, Some(0x244f80));
        assert_eq!(r.settings, Some(0x2f6ec0));
        assert_eq!(r.base_temp, Some(0x373bc0));
    }
}
