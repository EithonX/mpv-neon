use std::path::PathBuf;

const ICO: &[u8] = include_bytes!("assets/mpv-icon.ico");

fn read_u16(data: &[u8], start: usize) -> usize {
    usize::from(u16::from_le_bytes(
        data[start..start + 2].try_into().expect("ICO word"),
    ))
}

fn read_u32(data: &[u8], start: usize) -> usize {
    u32::from_le_bytes(data[start..start + 4].try_into().expect("ICO dword")) as usize
}

fn pad(output: &mut Vec<u8>) {
    while !output.len().is_multiple_of(4) {
        output.push(0);
    }
}

fn entry(output: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    pad(output);
    output.extend_from_slice(&u32::try_from(data.len()).expect("icon size").to_le_bytes());
    output.extend_from_slice(&32u32.to_le_bytes());
    for value in [0xffffu16, kind, 0xffff, name] {
        output.extend_from_slice(&value.to_le_bytes());
    }
    output.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    output.extend_from_slice(&(if kind == 0 { 0u16 } else { 0x1030 }).to_le_bytes());
    output.extend_from_slice(&0u16.to_le_bytes()); // language-neutral
    output.extend_from_slice(&0u32.to_le_bytes()); // Version
    output.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    output.extend_from_slice(data);
    pad(output);
}

fn icon_resource() -> Vec<u8> {
    // Microsoft .res: a null header, RT_ICON entries, then RT_GROUP_ICON.
    // Reuse original image payloads; only the ICO directory offsets change
    // to per-image resource IDs. This needs no RC executable or build dependency.
    assert_eq!(read_u16(ICO, 0), 0);
    assert_eq!(read_u16(ICO, 2), 1);
    let count = read_u16(ICO, 4);
    assert!((1..=64).contains(&count));
    assert!(6 + count * 16 <= ICO.len());
    let mut result = Vec::new();
    let mut group = ICO[..6].to_vec();
    entry(&mut result, 0, 0, &[]);
    for i in 0..count {
        let directory = 6 + i * 16;
        let length = read_u32(ICO, directory + 8);
        let offset = read_u32(ICO, directory + 12);
        assert!(length > 0 && offset >= 6 + count * 16);
        let image = ICO
            .get(offset..offset.checked_add(length).expect("icon extent"))
            .expect("ICO image bounds");
        let id = u16::try_from(i + 1).expect("icon ID");
        entry(&mut result, 3, id, image);
        group.extend_from_slice(&ICO[directory..directory + 12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    entry(&mut result, 14, 1, &group);
    result
}

fn main() {
    println!("cargo:rerun-if-changed=assets/mpv-icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        let resource =
            PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("neon-icon.res");
        std::fs::write(&resource, icon_resource()).expect("write Windows icon resource");
        // link.exe accepts a binary .res input; the manager is the only binary
        // that represents the desktop application, not the cplugin.
        println!("cargo:rustc-link-arg-bin=neon={}", resource.display());
    }
}
