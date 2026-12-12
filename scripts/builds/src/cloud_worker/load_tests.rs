use super::*;

/// What `SCRIPT` prints on a box, with the second CPU line a second later.
const PRINTED: &str = "64
7.22 12.35 8.94 15/920 306968
cpu  36000 900000 130000 10700000 118000 0 2000 100 0 0
cpu  36400 900000 130100 10700400 118100 0 2000 100 0 0
MemTotal:       129109668 kB
MemAvailable:   117804952 kB
pswpin 3
pswpout 4
/dev/nvme1n1     411725224 94280600 317428240      23% /var/lib/builds
";

#[test]
fn a_box_reading_is_read_from_the_scripts_lines() {
    assert_eq!(
        parse(PRINTED),
        Some(BoxLoad {
            cores: 64,
            load: [7.22, 12.35, 8.94],
            // Of 1000 ticks, 500 were neither idle nor waiting.
            cpu_percent: 50,
            memory_total_bytes: 129109668 * 1024,
            memory_used_bytes: (129109668 - 117804952) * 1024,
            swapped_pages: 7,
            free_kib: 317428240,
        })
    );
}

#[test]
fn a_reading_that_lacks_a_figure_is_none() {
    let without_volume = PRINTED.rsplit_once("/dev").unwrap().0;
    assert_eq!(parse(without_volume), None);
}
