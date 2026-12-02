//! What `builds review` prints: the findings by group, then one line of totals.

use std::collections::HashMap;

use crate::review::judge::Dispute;
use crate::review::record::{Call, Finding, Settle, Settled};
use crate::text::{one_line, plural};

/// A run's calls with their findings, by group.
pub fn run_report(calls: &[Call], findings: &[Finding]) -> String {
    run_report_with_disputes(calls, findings, &HashMap::new())
}

/// `run_report`, with each dispute of <disputes>, keyed by finding id, printed
/// under its finding.
pub fn run_report_with_disputes(
    calls: &[Call],
    findings: &[Finding],
    disputes: &HashMap<i64, Dispute>,
) -> String {
    let mut out = String::new();
    for call in calls {
        let own: Vec<&Finding> = findings
            .iter()
            .filter(|f| f.group == call.group && f.run_id == call.run_id)
            .collect();
        let accepted: Vec<&&Finding> = own.iter().filter(|f| f.counts()).collect();
        out.push_str(&call_line(
            &call.group,
            &call.model,
            call.failure.as_deref(),
            accepted.len(),
        ));
        for finding in accepted {
            out.push_str(&finding_text(finding));
            if let Some(dispute) = disputes.get(&finding.id) {
                out.push_str(&dispute_text(dispute));
            }
        }
        for finding in own.iter().filter(|f| !f.counts()) {
            out.push_str(&format!(
                "  dropped by builds, finding {} ({}): {}\n",
                finding.id,
                finding.rule,
                finding.check_failed.as_deref().unwrap_or("")
            ));
        }
    }
    out.push_str(&totals(calls, findings));
    out.push('\n');
    out
}

/// The dispute of a finding, indented under the finding's settles: who
/// disputed it and why, and the judge's keep when the judge kept the finding.
/// A second settle of the finding is in the finding's own lines.
pub(super) fn dispute_text(dispute: &Dispute) -> String {
    let mut out = format!(
        "    disputed by {}: {}\n",
        dispute.by,
        one_line(&dispute.why)
    );
    if let Some((why, by)) = &dispute.kept {
        out.push_str(&format!(
            "    kept by {by} after the dispute: {}\n",
            one_line(why)
        ));
    }
    out
}

/// A call's line above its findings: its group and model, then why it
/// failed or how many findings it raised.
fn call_line(group: &str, model: &str, failure: Option<&str>, findings: usize) -> String {
    match (failure, findings) {
        (Some(why), _) => format!("{group} ({model}): the review failed: {why}\n"),
        (None, 0) => format!("{group} ({model}): no findings\n"),
        (None, count) => format!("{group} ({model}): {}\n", plural(count, "finding")),
    }
}

/// A finding, indented under its group.
pub fn finding_text(finding: &Finding) -> String {
    let (file, line) = finding.location();
    let mut out = format!(
        "  finding {} {}",
        finding.id,
        raised(
            finding.blocking,
            &finding.rule,
            file,
            line,
            &finding.clause,
            &finding.code,
            &finding.problem
        )
    );
    match &finding.settled {
        None => {}
        Some(Settled::Once(settle)) => out.push_str(&settle_line("settled", settle)),
        Some(Settled::Again { first, second }) => {
            out.push_str(&settle_line("settled", first));
            out.push_str(&settle_line("settled again as", second));
        }
        Some(Settled::Allowed { confirmed, allowed }) => {
            out.push_str(&settle_line("settled", confirmed));
            out.push_str(&format!(
                "    the person allowed it to land, and {} recorded their words: {}\n",
                allowed.by,
                one_line(&allowed.why)
            ));
        }
    }
    if let Some(run) = finding.closed_by {
        out.push_str(&format!("    Review run {run} closed the finding.\n"));
    }
    out
}

/// The findings of a landing that are open and confirmed, one line each, or
/// the line that says there are none.
pub fn open_confirmed(findings: &[Finding]) -> String {
    let open: Vec<&Finding> = findings.iter().filter(|f| f.is_open()).collect();
    if open.is_empty() {
        return "No confirmed finding is open.\n".to_string();
    }
    let mut out = format!("{}:\n", plural(open.len(), "open confirmed finding"));
    for finding in open {
        let (file, line) = finding.location();
        out.push_str(&format!(
            "  finding {} ({}, {file}:{line}): {}\n",
            finding.id,
            finding.rule,
            one_line(&finding.problem)
        ));
    }
    out
}

pub(super) fn closed_text(run: i64, finding: i64) -> String {
    format!("Run {run} closed finding {finding}.\n")
}

/// The line that says group <group> found finding <finding>, which run
/// <closing> closed, still fixed, and that run <run> closed it again.
pub(super) fn rechecked_text(group: &str, finding: i64, closing: i64, run: i64) -> String {
    format!(
        "{group} checked finding {finding}, which run {closing} closed, and the problem is still gone. Run {run} closed it again.\n"
    )
}

/// The line that says group <group> opened finding <finding> again, which run
/// <closing> closed, and why.
pub(super) fn reopened_text(group: &str, finding: i64, closing: i64, reason: &str) -> String {
    format!(
        "{group} opened finding {finding} again, which run {closing} closed. {}\n",
        one_line(reason)
    )
}

/// What a reviewer raised, after the finding's number: whether it blocks,
/// its rule and place, then its clause, code and problem.
fn raised(
    blocking: bool,
    rule: &str,
    file: &str,
    line: i64,
    clause: &str,
    code: &str,
    problem: &str,
) -> String {
    let kind = if blocking {
        "blocking"
    } else {
        "reported only"
    };
    format!(
        "({kind}) {rule}, {file}:{line}\n    clause: {}\n    code: {}\n    problem: {}\n",
        one_line(clause),
        one_line(code),
        one_line(problem),
    )
}

/// A settle as one indented line: `<word> <how> by <who>: <why>`.
fn settle_line(word: &str, settle: &Settle) -> String {
    format!(
        "    {word} {} by {}: {}\n",
        settle.how,
        settle.by,
        one_line(&settle.why)
    )
}

/// `3 groups, 2 findings (1 blocking), 1 dropped by builds, 1200 tokens in, 80 out`.
pub fn totals(calls: &[Call], findings: &[Finding]) -> String {
    let accepted = findings.iter().filter(|f| f.counts()).count();
    let blocking = findings.iter().filter(|f| f.counts() && f.blocking).count();
    let dropped = findings.len() - accepted;
    let tokens = super::call::tokens_text(
        super::call::sum_tokens(calls.iter().map(|call| call.usage.tokens)),
        true,
    );
    format!(
        "{}, {} ({blocking} blocking), {dropped} dropped by builds, {tokens}",
        plural(calls.len(), "group"),
        plural(accepted, "finding"),
    )
}
