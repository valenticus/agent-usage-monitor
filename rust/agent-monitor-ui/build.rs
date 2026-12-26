use std::path::PathBuf;

#[path = "src/aum_icon.rs"]
#[allow(dead_code)]
mod aum_icon;

/// Frame sizes in the EXE icon: the spec's 16/24/32/48/256 plus 20/40/64 for
/// 125%/150%/200% scaling of the 16/32 px shell sizes.
const ICON_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

fn main() {
    // Debug and test builds carry element debug info so the UI tests can read
    // the real bounds of every element (ElementHandle); release builds do not.
    let config = slint_build::CompilerConfiguration::new()
        .with_debug_info(std::env::var("PROFILE").as_deref() == Ok("debug"));
    slint_build::compile_with_config("ui/main.slint", config).expect("Slint UI compilation failed");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/aum_icon.rs");
    bundle_provider_icons();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // The toast sender icon, encoded here instead of at every start.
        let output = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
        icon_png(256)
            .and_then(|png| {
                std::fs::write(output.join("notification-icon.png"), png)
                    .map_err(|error| error.to_string())
            })
            .expect("write notification-icon.png");
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            if let Err(error) = embed_windows_icon() {
                println!("cargo:warning=Windows icon resource was not embedded: {error}");
            }
            embed_windows_manifest();
        } else {
            println!(
                "cargo:warning=Windows icon and manifest embedding are configured for the MSVC linker only"
            );
        }
    }
}

/// Embeds `windows/agent-usage-monitor.manifest` (asInvoker, PerMonitorV2 DPI
/// awareness) into the GUI executable only, so the Inno, portable and MSIX
/// builds keep one identical GUI binary. `/MANIFESTUAC:NO`: the execution level
/// comes from the manifest file instead of a linker-generated fragment.
fn embed_windows_manifest() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir"))
        .join("windows")
        .join("agent-usage-monitor.manifest");
    println!("cargo:rerun-if-changed={}", manifest.display());
    for argument in [
        "/MANIFEST:EMBED".to_string(),
        format!("/MANIFESTINPUT:{}", manifest.display()),
        "/MANIFESTUAC:NO".to_string(),
    ] {
        println!("cargo:rustc-link-arg-bin=agent-usage-monitor={argument}");
    }
}

/// Optional build-time override filenames accepted by `provider_icons.rs`.
/// Bundled only when `AUM_PROVIDER_ICONS_DIR` is explicitly set and non-empty.
const OVERRIDE_PROVIDER_ICON_FILES: [&str; 18] = [
    "codex-on-dark.png",
    "OAI_OpenAI-Blossom_White.png",
    "codex-on-light.png",
    "OAI_OpenAI-Blossom_Black.png",
    "codex.png",
    "claude-on-dark.png",
    "claude-on-light.png",
    "claude.png",
    "Claude Spark - Clay.png",
    "codex-on-dark.svg",
    "codex-on-light.svg",
    "codex.svg",
    "OAI_OpenAI-Blossom_White.svg",
    "OAI_OpenAI-Blossom_Black.svg",
    "claude-on-dark.svg",
    "claude-on-light.svg",
    "claude.svg",
    "Claude Spark - Clay.svg",
];
const TRACKED_PROVIDER_ICON_FILES: [&str; 3] = [
    "OAI_OpenAI-Blossom_White.svg",
    "OAI_OpenAI-Blossom_Black.svg",
    "Claude Spark - Clay.svg",
];
const MAX_PROVIDER_ICON_BYTES: u64 = 2 * 1024 * 1024;

/// Embeds optional `AUM_PROVIDER_ICONS_DIR` overrides before tracked default SVGs.
fn bundle_provider_icons() {
    println!("cargo:rerun-if-env-changed=AUM_PROVIDER_ICONS_DIR");
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let tracked_dir = manifest.join("assets").join("providers");
    let mut sources: Vec<(PathBuf, &[&str])> = Vec::new();
    if let Some(dir) = std::env::var_os("AUM_PROVIDER_ICONS_DIR").filter(|v| !v.is_empty()) {
        sources.push((PathBuf::from(dir), &OVERRIDE_PROVIDER_ICON_FILES));
    }
    sources.push((tracked_dir.clone(), &TRACKED_PROVIDER_ICON_FILES));
    let mut entries = String::new();
    for (dir, files) in sources {
        println!("cargo:rerun-if-changed={}", dir.display());
        for name in files {
            let path = dir.join(name);
            println!("cargo:rerun-if-changed={}", path.display());
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            if !metadata.is_file() || metadata.len() > MAX_PROVIDER_ICON_BYTES {
                println!("cargo:warning=Provider icon skipped (not a file or over 2 MiB): {name}");
                continue;
            }
            let absolute = path.canonicalize().unwrap_or(path);
            entries.push_str(&format!(
                "    ({name:?}, include_bytes!({:?})),\n",
                absolute.to_string_lossy()
            ));
        }
    }
    if entries.is_empty() {
        println!(
            "cargo:warning=No provider icons bundled (tracked sources missing in {})",
            tracked_dir.display()
        );
    }
    let output = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(
        output.join("bundled_provider_icons.rs"),
        format!(
            "/// Provider marks embedded at build time: (lookup name, file bytes).\npub const BUNDLED: &[(&str, &[u8])] = &[\n{entries}];\n"
        ),
    )
    .expect("write bundled_provider_icons.rs");
}

/// Embeds the static AUM mark as icon resource 1 without `rc.exe`: the
/// compiled resource (`.res`) format is written directly and handed to the
/// MSVC linker, which converts it with its bundled `cvtres`.
fn embed_windows_icon() -> Result<(), String> {
    let output = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("OUT_DIR is missing")?);
    let frames: Vec<(u32, Vec<u8>)> = ICON_SIZES
        .into_iter()
        .map(|size| {
            // The shell reads PNG frames since Vista; as a DIB the 256 px
            // frame alone takes 264 KiB.
            let frame = if size == 256 {
                icon_png(size)
            } else {
                Ok(icon_dib(size))
            };
            frame.map(|frame| (size, frame))
        })
        .collect::<Result<_, _>>()?;

    // Loose .ico for the installer and the Portable ZIP (build-installer.ps1).
    std::fs::write(output.join("aum-app.ico"), ico_file(&frames))
        .map_err(|error| error.to_string())?;

    let resource = output.join("aum-icon.res");
    std::fs::write(&resource, res_file(&frames)).map_err(|error| error.to_string())?;
    println!(
        "cargo:rustc-link-arg-bin=agent-usage-monitor={}",
        resource.display()
    );
    Ok(())
}

/// One 32-bit icon image: BITMAPINFOHEADER (double height), bottom-up BGRA
/// pixels, then an all-zero AND mask (alpha carries the transparency).
fn icon_dib(size: u32) -> Vec<u8> {
    let rgba = aum_icon::render_rgba(size);
    let mask_stride = size.div_ceil(32) * 4;
    let image_size = size * size * 4;
    let mut dib = Vec::with_capacity((40 + image_size + mask_stride * size) as usize);
    push_u32(&mut dib, 40);
    push_u32(&mut dib, size);
    push_u32(&mut dib, size * 2);
    push_u16(&mut dib, 1);
    push_u16(&mut dib, 32);
    push_u32(&mut dib, 0);
    push_u32(&mut dib, image_size);
    for _ in 0..4 {
        push_u32(&mut dib, 0);
    }
    for row in (0..size).rev() {
        for column in 0..size {
            let offset = ((row * size + column) * 4) as usize;
            let [r, g, b, a] = [
                rgba[offset],
                rgba[offset + 1],
                rgba[offset + 2],
                rgba[offset + 3],
            ];
            dib.extend_from_slice(&[b, g, r, a]);
        }
    }
    dib.resize(dib.len() + (mask_stride * size) as usize, 0);
    dib
}

fn icon_png(size: u32) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, size, size);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    encoder
        .write_header()
        .and_then(|mut writer| {
            writer.write_image_data(&aum_icon::render_rgba(size))?;
            writer.finish()
        })
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

fn dimension_byte(size: u32) -> u8 {
    if size >= 256 { 0 } else { size as u8 }
}

fn ico_file(frames: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut ico = Vec::new();
    push_u16(&mut ico, 0);
    push_u16(&mut ico, 1);
    push_u16(&mut ico, frames.len() as u16);
    let mut offset = (6 + frames.len() * 16) as u32;
    for (size, frame) in frames {
        ico.push(dimension_byte(*size));
        ico.push(dimension_byte(*size));
        ico.extend_from_slice(&[0, 0]);
        push_u16(&mut ico, 1);
        push_u16(&mut ico, 32);
        push_u32(&mut ico, frame.len() as u32);
        push_u32(&mut ico, offset);
        offset += frame.len() as u32;
    }
    for (_, frame) in frames {
        ico.extend_from_slice(frame);
    }
    ico
}

/// Win32 compiled resource file: a null header entry, one RT_ICON per frame
/// (ids 1..n) and RT_GROUP_ICON 1 referencing them, which `LoadIconW(hinst, 1)`
/// and Explorer use.
fn res_file(frames: &[(u32, Vec<u8>)]) -> Vec<u8> {
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    const MOVEABLE_PURE_DISCARDABLE: u16 = 0x1030;
    const MOVEABLE_DISCARDABLE: u16 = 0x1010;

    let mut res = Vec::new();
    res_entry(&mut res, 0, 0, 0, &[]);
    let mut group = Vec::new();
    push_u16(&mut group, 0);
    push_u16(&mut group, 1);
    push_u16(&mut group, frames.len() as u16);
    for (index, (size, frame)) in frames.iter().enumerate() {
        let id = index as u16 + 1;
        res_entry(&mut res, RT_ICON, id, MOVEABLE_DISCARDABLE, frame);
        group.push(dimension_byte(*size));
        group.push(dimension_byte(*size));
        group.extend_from_slice(&[0, 0]);
        push_u16(&mut group, 1);
        push_u16(&mut group, 32);
        push_u32(&mut group, frame.len() as u32);
        push_u16(&mut group, id);
    }
    res_entry(
        &mut res,
        RT_GROUP_ICON,
        1,
        MOVEABLE_PURE_DISCARDABLE,
        &group,
    );
    res
}

/// RESOURCEHEADER with ordinal type and name (32 bytes), data, DWORD padding.
fn res_entry(res: &mut Vec<u8>, type_id: u16, name_id: u16, flags: u16, data: &[u8]) {
    push_u32(res, data.len() as u32);
    push_u32(res, 32);
    push_u16(res, 0xFFFF);
    push_u16(res, type_id);
    push_u16(res, 0xFFFF);
    push_u16(res, name_id);
    push_u32(res, 0); // DataVersion
    push_u16(res, flags);
    push_u16(res, 0); // LANG_NEUTRAL
    push_u32(res, 0); // Version
    push_u32(res, 0); // Characteristics
    res.extend_from_slice(data);
    while res.len() % 4 != 0 {
        res.push(0);
    }
}

fn push_u16(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}
