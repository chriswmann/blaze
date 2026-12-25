use super::*;
use crate::libraries::{Library, LibraryKind, host_linked};

/// One dynamic symbol of a made library: its name, its `versym` word, its address.
type Symbol = (&'static str, u16, u64);

/// An x86-64 shared object made by hand that defines `versions` (index 2 upwards; index 1 is the
/// library's own name) and `symbols`: the ELF header, then four sections and the null one, each
/// field at its offset in the gABI's structures.
fn shared(versions: &[&str], symbols: &[Symbol]) -> std::vec::Vec<u8> {
    let mut strings = std::vec![0u8];
    let mut intern = |text: &str| {
        let at = strings.len() as u32;
        strings.extend_from_slice(text.as_bytes());
        strings.push(0);
        at
    };
    let mut verdefs = std::vec::Vec::new();
    for (k, version) in ["libx.so.1"].iter().chain(versions).enumerate() {
        let next = if k == versions.len() { 0u32 } else { 28 };
        verdefs.extend_from_slice(&1u16.to_le_bytes()); // vd_version
        verdefs.extend_from_slice(&u16::from(k == 0).to_le_bytes()); // vd_flags
        verdefs.extend_from_slice(&(k as u16 + 1).to_le_bytes()); // vd_ndx
        verdefs.extend_from_slice(&1u16.to_le_bytes()); // vd_cnt
        verdefs.extend_from_slice(&0u32.to_le_bytes()); // vd_hash
        verdefs.extend_from_slice(&20u32.to_le_bytes()); // vd_aux
        verdefs.extend_from_slice(&next.to_le_bytes());
        verdefs.extend_from_slice(&intern(version).to_le_bytes()); // vda_name
        verdefs.extend_from_slice(&0u32.to_le_bytes()); // vda_next
    }
    let mut table = std::vec![0u8; SYM];
    let mut versyms = std::vec![0u8; 2];
    for &(name, versym, at) in symbols {
        table.extend_from_slice(&intern(name).to_le_bytes());
        table.extend_from_slice(&[0x12, 0]);
        table.extend_from_slice(&u16::from(at != 0).to_le_bytes()); // st_shndx: 0 is undefined
        table.extend_from_slice(&at.to_le_bytes());
        table.extend_from_slice(&0u64.to_le_bytes());
        versyms.extend_from_slice(&versym.to_le_bytes());
    }
    let mut out = std::vec![0u8; 64];
    out[..7].copy_from_slice(&[0x7F, b'E', b'L', b'F', 2, 1, 1]);
    out[0x10] = 3;
    out[0x12] = 62;
    out[0x3a] = 64;
    out[0x3c] = 5;
    let mut headers = std::vec![0u8; 64];
    for (kind, bytes, link) in [(SHT_DYNSYM, &table, 2u32), (3, &strings, 0), (SHT_GNU_VERSYM, &versyms, 1), (SHT_GNU_VERDEF, &verdefs, 2)] {
        let mut header = [0u8; 64];
        header[4..8].copy_from_slice(&kind.to_le_bytes());
        header[0x18..0x20].copy_from_slice(&(out.len() as u64).to_le_bytes());
        header[0x20..0x28].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
        header[0x28..0x2c].copy_from_slice(&link.to_le_bytes());
        headers.extend_from_slice(&header);
        out.extend_from_slice(bytes);
    }
    let shoff = out.len() as u64;
    out[0x28..0x30].copy_from_slice(&shoff.to_le_bytes());
    out.extend_from_slice(&headers);
    out
}

fn text(bytes: &[u8]) -> Result<std::string::String, SonameError> {
    let alloc = blaze_own::testing::bump().alloc();
    let mut out = Vec::new_in(alloc);
    of_library(Platform::LinuxX86_64, bytes, &mut out, alloc)?;
    Ok(std::string::String::from_utf8(out.to_vec()).unwrap())
}

/// A name is held where a reference with no version binds other code than a linker does: its
/// first version (index 2, hidden) is at another address than its default. Not held: one
/// address under both, one version alone, no first version (the loader takes the default), a
/// default at the first version, an import.
#[test]
fn a_name_is_held_where_its_first_version_is_other_code() {
    let lib = shared(
        &["V1", "V2", "V3"],
        &[
            ("same", 2 | HIDDEN, 0x10),
            ("same", 3, 0x10),
            ("old", 4, 0x30),
            ("old", 2 | HIDDEN, 0x20),
            ("old", 3 | HIDDEN, 0x28),
            ("alone", 2, 0x40),
            ("later", 3 | HIDDEN, 0x50),
            ("later", 4, 0x60),
            ("first", 2, 0x70),
            ("first", 3 | HIDDEN, 0x80),
            ("new", 3, 0x98),
            ("new", 2 | HIDDEN, 0x90),
            ("import", 3, 0),
        ],
    );
    assert!(text(&lib).is_ok_and(|text| text == "new V2\nold V3\n"));
}

/// A version index no definition names is refused, never left out.
#[test]
fn an_index_with_no_name_is_refused() {
    let lib = shared(&["V1"], &[("old", 2 | HIDDEN, 0x20), ("old", 9, 0x30)]);
    assert!(matches!(text(&lib), Err(SonameError::Read(ReadError::Malformed { .. }))));
}

/// The record's text reads back as written; other text is refused whole.
#[test]
fn the_text_is_read_as_written() {
    let versions = Versions::read("new V2\nold V3\n").unwrap();
    assert!(versions.iter().eq([Version { symbol: "new", version: "V2" }, Version { symbol: "old", version: "V3" }]));
    assert_eq!(Versions::read(""), Some(Versions::NONE));
    for bad in ["old V3\nnew V2\n", "old V3", "old\n", "old V3 V4\n", "old V3\nold V3\n", " V3\n"] {
        assert_eq!(Versions::read(bad), None, "{bad:?}");
    }
}

/// glibc's old names have a version on x86-64 alone, a host library's its own, and a name with
/// one version none.
#[test]
fn a_reference_names_the_version_of_the_library_that_states_it() {
    let library = Library { kind: LibraryKind::Dylib, name: "asound" };
    let versions = Versions::read("snd_pcm_hw_params_get_rate ALSA_0.9.0rc4\n").unwrap();
    let libraries = [host_linked(library, Platform::LinuxX86_64, "libasound.so.2", versions)];
    let x64 = |symbol: &str| wanted(Platform::LinuxX86_64, &libraries, symbol.as_bytes());
    assert_eq!(x64("realpath"), Some(("libc.so.6", "GLIBC_2.3")));
    assert_eq!(x64("snd_pcm_hw_params_get_rate"), Some(("libasound.so.2", "ALSA_0.9.0rc4")));
    assert_eq!(x64("snd_pcm_open"), None);
    assert_eq!(wanted(Platform::LinuxArm64, &[], b"realpath"), None);
    assert!(GLIBC_X86_64.is_sorted_by(|a, b| a.0 < b.0));
}
