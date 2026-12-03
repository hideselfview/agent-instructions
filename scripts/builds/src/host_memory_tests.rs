use super::*;
use std::cell::{Cell, RefCell};

fn host(name: &str) -> Host {
    Host {
        name: name.to_string(),
        target: Some(format!("u@{name}")),
        cores: 10,
        speed: Some(0.8),
        band: None,
    }
}
use crate::testing::Scratch;
use std::os::unix::fs::PermissionsExt;

#[test]
fn reads_the_lines_the_script_prints() {
    let memory = Memory::parse(
        "memory_free_percent=61\nswap_used_mib=12.50\nmemory_available_kib=5600\nmemory_pressure_level=2\n",
    )
    .unwrap();
    assert_eq!(
        memory,
        Memory {
            free_percent: 61,
            swap_used_mib: 12.5,
            available_kib: 5600,
            pressure: Pressure::Warning,
            swap_grew_mib: None,
        }
    );
    assert!(memory.under_pressure());
    assert_eq!(
        memory.text(),
        "memory pressure warning, 61% free, swap 12M used"
    );
    assert!(!Memory::at_rest().under_pressure());
    let swapping = Memory {
        swap_used_mib: 2400.0,
        ..Memory::at_rest()
    };
    assert!(!swapping.under_pressure(), "swap alone is not pressure");
    assert!(
        Memory {
            pressure: Pressure::Critical,
            ..swapping
        }
        .under_pressure()
    );
}

/// One test for each answer that lacks a line or a value, which fails the
/// reading.
macro_rules! fails_to_parse {
    ($($name:ident: $text:expr,)*) => {
        $(
            #[test]
            fn $name() {
                assert!(Memory::parse($text).is_err(), "{:?}", $text);
            }
        )*
    };
}

fails_to_parse! {
    an_answer_with_no_free_share_fails:
        "swap_used_mib=0\nmemory_available_kib=1\nmemory_pressure_level=1\n",
    an_answer_with_no_swap_fails:
        "memory_free_percent=61\nmemory_available_kib=1\nmemory_pressure_level=1\n",
    an_answer_with_no_pressure_level_fails:
        "memory_free_percent=61\nswap_used_mib=0\nmemory_available_kib=1\n",
    an_answer_with_no_memory_available_fails:
        "memory_free_percent=61\nswap_used_mib=0\nmemory_pressure_level=1\n",
    an_empty_memory_available_fails:
        "memory_free_percent=61\nswap_used_mib=0\nmemory_available_kib=\nmemory_pressure_level=1\n",
    an_empty_pressure_level_fails:
        "memory_free_percent=61\nswap_used_mib=0\nmemory_available_kib=1\nmemory_pressure_level=\n",
    an_empty_free_share_fails:
        "memory_free_percent=\nswap_used_mib=0\nmemory_available_kib=1\nmemory_pressure_level=1\n",
    an_empty_swap_fails:
        "memory_free_percent=61\nswap_used_mib=\nmemory_available_kib=1\nmemory_pressure_level=1\n",
}

/// The script turns the unit of `vm.swapusage` into MiB, reads the free
/// percentage `memory_pressure` prints and the kernel's pressure level, and
/// counts the free, file-backed and purgeable pages as the memory available.
#[test]
fn the_script_reads_memory_pressure_and_swap_in_any_unit() {
    let scratch = Scratch::new("host-memory");
    let bin = scratch.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    program(
        "memory_pressure",
        "echo 'The system has 17179869184 (1048576 pages)'; echo 'System-wide memory free percentage: 37%'",
    );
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
                "case \"$2\" in kern.*) echo 4;; hw.pagesize) printf '16384\\n100\\n200\\n50\\n';; *) echo '{swap}';; esac"
            ),
        );
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("os=Darwin\n{SCRIPT}"))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        let memory = Memory::parse(&String::from_utf8_lossy(&output.stdout)).unwrap();
        assert_eq!(memory.free_percent, 37);
        assert_eq!(memory.pressure, Pressure::Critical);
        assert_eq!(memory.swap_used_mib, mib, "{swap}");
        assert_eq!(memory.available_kib, 350 * 16, "350 pages of 16 KiB");
    }
}

/// A pressure level the kernel does not define fails the probe and names the
/// value, so health says the host's answer cannot be read.
#[test]
fn an_unknown_pressure_level_fails_naming_the_value() {
    let fault = Memory::parse(
        "memory_free_percent=61\nswap_used_mib=0\nmemory_available_kib=1\nmemory_pressure_level=3\n",
    )
        .unwrap_err()
        .text();
    assert!(fault.contains("\"3\""), "{fault}");
}

/// A host takes no new work while the kernel reports pressure at warning or
/// critical, or while its swap grew over the window; swap in use that does
/// not grow, and a growth under the threshold, hold nothing back.
#[test]
fn memory_is_short_under_pressure_or_while_the_swap_grows() {
    assert_eq!(Memory::at_rest().short(), None);
    let swapping = Memory {
        swap_used_mib: 11_000.0,
        ..Memory::at_rest()
    };
    assert_eq!(swapping.short(), None, "swap that stays holds nothing back");
    let growing = |grew| Memory {
        swap_grew_mib: Some(grew),
        ..swapping
    };
    assert_eq!(growing(SWAP_GROWTH_MIB - 1.0).short(), None);
    let short = growing(SWAP_GROWTH_MIB).short().unwrap();
    assert_eq!(short, Short::SwapGrowing(SWAP_GROWTH_MIB));
    assert_eq!(
        short.words(),
        "its swap in use grew 256M in the last 5 minutes"
    );
    // The hold's words carry no figure, so a growing swap is one hold.
    assert_eq!(short.hold_words(), "its swap in use is growing");
    let warning = Memory {
        pressure: Pressure::Warning,
        ..Memory::at_rest()
    };
    assert_eq!(warning.short(), Some(Short::Pressure(Pressure::Warning)));
    assert_eq!(
        warning.short().unwrap().words(),
        "its memory pressure is warning"
    );
}

/// A host under memory pressure takes no new step: the lane holds the step,
/// names the memory once, records the hold for health, and goes on once the
/// memory is free.
#[test]
fn a_host_under_memory_pressure_takes_no_new_step() {
    let pressed = Memory {
        pressure: Pressure::Warning,
        ..Memory::at_rest()
    };
    let swapping = Memory {
        swap_grew_mib: Some(900.0),
        ..Memory::at_rest()
    };
    let readings = RefCell::new(vec![pressed, pressed, swapping, Memory::at_rest()].into_iter());
    let said = RefCell::new(Vec::new());
    let recorded = RefCell::new(Vec::new());
    let waits = Cell::new(0);
    let ready = hold_for_memory(
        &host("m1"),
        &|| Ok(readings.borrow_mut().next().unwrap()),
        &|words| said.borrow_mut().push(words.to_string()),
        &|holds| {
            recorded.borrow_mut().push(holds);
            Ok(())
        },
        &|| {
            waits.set(waits.get() + 1);
            Ok(Ran::Finished)
        },
    )
    .unwrap();
    assert!(ready);
    assert_eq!(
        waits.get(),
        3,
        "the step starts only once a reading is clear"
    );
    let recorded = recorded.into_inner();
    assert_eq!(
        recorded.len(),
        3,
        "a reading of the same reason records nothing"
    );
    let since = recorded[0].as_ref().unwrap().since;
    assert_eq!(
        recorded,
        [
            Some(Hold {
                what: Wait::on(
                    &host("m1"),
                    vec![WaitReason::MemoryShort {
                        why: "its memory pressure is warning".to_string()
                    }]
                ),
                since
            }),
            Some(Hold {
                what: Wait::on(
                    &host("m1"),
                    vec![WaitReason::MemoryShort {
                        why: "its swap in use is growing".to_string()
                    }]
                ),
                since
            }),
            None,
        ]
    );
    assert_eq!(
        said.into_inner(),
        [
            "waiting for host m1 to start the step, since its memory pressure is warning, so builds starts no new step there until its memory frees",
            "waiting for host m1 to start the step, since its swap in use is growing, so builds starts no new step there until its memory frees",
            "host m1 has memory free again",
        ]
    );
}
