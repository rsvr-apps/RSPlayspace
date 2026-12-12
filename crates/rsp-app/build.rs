fn main() {
    embed_icon();
}

/// Builds the app's icon (`icon.ico`, made from the brand logo) into the
/// Windows exe, so Explorer, the Start menu and the taskbar show it
/// instead of Windows' blank one. The resource file is written here (no
/// rc.exe, no extra crate); the MSVC linker takes a `.res` as is.
fn embed_icon() {
    println!("cargo:rerun-if-changed=icon.ico");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if !(windows && msvc) {
        return;
    }
    let ico = std::fs::read("icon.ico").expect("reading icon.ico");
    let res = ico_to_res(&ico).expect("icon.ico is not a valid .ico file");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("icon.res");
    std::fs::write(&out, res).expect("writing icon.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// `.ico` → `.res`: every image as an RT_ICON, plus the RT_GROUP_ICON
/// (id 1) that lists them.
fn ico_to_res(ico: &[u8]) -> Option<Vec<u8>> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(ico.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_le_bytes(ico.get(o..o + 4)?.try_into().ok()?));
    if u16_at(0)? != 0 || u16_at(2)? != 1 {
        return None;
    }
    let count = u16_at(4)?;
    let mut res = Vec::new();
    // Every .res starts with an empty entry.
    res_entry(&mut res, 0, 0, 0, 0, &[]);
    let mut group = Vec::new();
    for v in [0u16, 1, count] {
        group.extend(v.to_le_bytes());
    }
    for i in 0..count {
        let e = 6 + 16 * i as usize;
        let (size, offset) = (u32_at(e + 8)? as usize, u32_at(e + 12)? as usize);
        let image = ico.get(offset..offset.checked_add(size)?)?;
        let id = i + 1;
        res_entry(&mut res, 3, id, 0x1010, 0x0409, image); // RT_ICON
        // Width, height, colours, reserved, planes, bit count, size: as in
        // the .ico; then the RT_ICON id instead of the file offset.
        group.extend_from_slice(ico.get(e..e + 12)?);
        group.extend(id.to_le_bytes());
    }
    res_entry(&mut res, 14, 1, 0x1030, 0x0409, &group); // RT_GROUP_ICON
    Some(res)
}

/// One `.res` entry: a 32-byte header with a numeric type and name, then
/// the data, padded to 4 bytes.
fn res_entry(res: &mut Vec<u8>, kind: u16, name: u16, flags: u16, lang: u16, data: &[u8]) {
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32u32.to_le_bytes());
    for v in [0xFFFF, kind, 0xFFFF, name] {
        res.extend(v.to_le_bytes());
    }
    res.extend(0u32.to_le_bytes()); // data version
    res.extend(flags.to_le_bytes());
    res.extend(lang.to_le_bytes());
    res.extend(0u32.to_le_bytes()); // version
    res.extend(0u32.to_le_bytes()); // characteristics
    res.extend_from_slice(data);
    while !res.len().is_multiple_of(4) {
        res.push(0);
    }
}
