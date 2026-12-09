use super::*;
use crate::host_platform::Os;
use crate::testing::Scratch;

#[test]
fn reads_the_lines_the_script_prints() {
    let memory =
        Memory::parse("memory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=12.50\nmemory_pressure_level=2\n", Os::Mac)
            .unwrap();
    assert_eq!(
        memory,
        Memory {
            free_percent: 61,
            total_bytes: 16_000_000_000,
            swap_used_mib: 12.5,
            pressure: Pressure::Warning,
            vm: None,
        }
    );
    assert_eq!(
        memory.text(),
        "memory pressure warning, 61% free, swap 12M used"
    );
}

/// A Mac's compressor and swap figures come from the script's `vm_stat`
/// lines.
#[test]
fn reads_the_compressor_and_the_pages_swapped_of_a_mac() {
    let text = "memory_free_percent=61\nmemory_bytes=51539607552\nswap_used_mib=0\nmemory_pressure_level=1\ncompressor_bytes=4400000000\ncompressed_bytes=9800000000\nswapped_pages=1234\n";
    assert_eq!(
        Memory::parse(text, Os::Mac).unwrap().vm,
        Some(Vm {
            compressor_bytes: 4_400_000_000,
            compressed_bytes: 9_800_000_000,
            swapped_pages: 1234,
        })
    );
    assert_eq!(Memory::parse(text, Os::Linux).unwrap().vm, None);
}

/// One test for each answer that lacks a line or a value, which fails the
/// reading.
macro_rules! fails_to_parse {
    ($($name:ident: $text:expr,)*) => {
        $(
            #[test]
            fn $name() {
                assert!(Memory::parse($text, Os::Mac).is_err(), "{:?}", $text);
            }
        )*
    };
}

fails_to_parse! {
    an_answer_with_no_free_share_fails:
        "swap_used_mib=0\nmemory_pressure_level=1\n",
    an_answer_with_no_swap_fails:
        "memory_free_percent=61\nmemory_bytes=16000000000\nmemory_pressure_level=1\n",
    an_empty_pressure_level_fails:
        "memory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=0\nmemory_pressure_level=\n",
    an_empty_free_share_fails:
        "memory_free_percent=\nmemory_bytes=16000000000\nswap_used_mib=0\nmemory_pressure_level=1\n",
    an_answer_with_no_memory_size_fails:
        "memory_free_percent=61\nswap_used_mib=0\nmemory_pressure_level=1\n",
    an_empty_swap_fails:
        "memory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=\nmemory_pressure_level=1\n",
}

/// A Linux answer has no pressure level, so it is judged from the free share:
/// warning under 10% and critical under 5%.
fn linux_pressure_at(free: u32) -> Pressure {
    Memory::parse(
        &format!("memory_free_percent={free}\nmemory_bytes=16000000000\nswap_used_mib=0\n"),
        Os::Linux,
    )
    .unwrap()
    .pressure
}

#[test]
fn linux_at_61_percent_free_is_normal() {
    assert_eq!(linux_pressure_at(61), Pressure::Normal);
}

#[test]
fn linux_at_9_percent_free_is_warning() {
    assert_eq!(linux_pressure_at(9), Pressure::Warning);
}

#[test]
fn linux_at_4_percent_free_is_critical() {
    assert_eq!(linux_pressure_at(4), Pressure::Critical);
}

/// A macOS answer with no kernel pressure level fails.
#[test]
fn a_macos_answer_with_no_pressure_level_fails() {
    assert!(
        Memory::parse(
            "memory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=0\n",
            Os::Mac
        )
        .is_err()
    );
}

/// The script turns the unit of `vm.swapusage` into MiB, and reads the
/// kernel's pressure level and the free percentage `memory_pressure` prints.
#[test]
fn the_script_reads_memory_pressure_and_swap_in_any_unit() {
    let scratch = Scratch::new("host-memory");
    let bin = scratch.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = |name: &str, body: &str| {
        let path = bin.join(name);
        crate::testing::executable(&path, format!("#!/bin/sh\n{body}\n"));
    };
    program(
        "memory_pressure",
        "echo 'System-wide memory free percentage: 37%'",
    );
    let run = || {
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("os=Darwin\n{SCRIPT}"))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    for (swap, mib) in [
        (
            "total = 3072.00M  used = 1024.50M  free = 2047.50M  (encrypted)",
            1024.5,
        ),
        (
            "total = 4.00G  used = 2.00G  free = 2.00G  (encrypted)",
            2048.0,
        ),
        (
            "total = 0.00M  used = 0.00M  free = 0.00M  (encrypted)",
            0.0,
        ),
        (
            "total = 512.00K  used = 512.00K  free = 0.00K  (encrypted)",
            0.5,
        ),
    ] {
        program(
            "sysctl",
            &format!(
                "case \"$2\" in kern.*) echo 4;; hw.*) echo 16000000000;; *) echo '{swap}';; esac"
            ),
        );
        let memory = Memory::parse(&run(), Os::Mac).unwrap();
        assert_eq!(memory.free_percent, 37);
        assert_eq!(memory.total_bytes, 16_000_000_000);
        assert_eq!(memory.pressure, Pressure::Critical);
        assert_eq!(memory.swap_used_mib, mib, "{swap}");
    }
}

/// A pressure level the kernel does not define fails the probe and names the
/// value, so health says the host's answer cannot be read.
#[test]
fn an_unknown_pressure_level_fails_naming_the_value() {
    let fault = Memory::parse("memory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=0\nmemory_pressure_level=3\n", Os::Mac)
        .unwrap_err()
        .text();
    assert!(fault.contains("\"3\""), "{fault}");
}
