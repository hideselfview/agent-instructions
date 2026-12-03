use super::*;

#[test]
fn a_board_comparison_is_a_design_command() {
    let of = |line: &str| {
        let argv: Vec<String> = line.split(' ').map(str::to_string).collect();
        DesignCommand::of(&argv)
    };
    assert_eq!(
        of("builds shots draws bae abc def"),
        Some(DesignCommand::Comparison)
    );
    assert_eq!(of("builds design render /d/bae A"), None);
}
