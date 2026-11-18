//! The CSV-to-report generator: reads every bench's CSV under
//! `$RRPIR_RESULTS_DIR` and renders one Markdown and one LaTeX table per
//! paper-number ID (`docs/paper-numbers.md`).
//!
//! # Purpose
//!
//! Nine bench targets each write their own CSV, in their own column order,
//! with their own schema (`docs/paper-numbers.md`'s "Script → output"
//! column). This module is the single place that turns those CSVs into the
//! tables the paper actually needs: [`build_report`] reads each one (by
//! name, never by position — the same convention [`crate::eth_trace`]
//! already uses, generalized to every CSV this crate writes) and renders a
//! curated column subset per ID, plus T2 (Rewind vs. patch), which has no
//! CSV of its own and is derived here from `t1_staleness_ops.csv`.
//!
//! # Design
//!
//! [`CsvSource`] abstracts "where do a bench's rows come from" so this
//! module is unit-testable on small inline strings (a test-only in-memory
//! `CsvSource`) without touching the filesystem; [`DirCsvSource`] is the real
//! implementation `src/bin/report.rs` uses, reading
//! `crate::csv::results_dir()`. A missing CSV renders as "not run" (never
//! an error); a CSV that exists but fails to parse (a header-less file, or
//! a short data row) renders as an inline error for *that* section only —
//! [`build_report`] itself never fails and never panics, so one malformed
//! file cannot blank the other eight sections.
//!
//! [`Table`]/[`Row`] are a minimal, generic CSV reader (split on `,`, no
//! quoting — matching [`crate::csv::CsvSink`]'s own writer, which never
//! quotes a field because every field this crate writes is a plain number,
//! identifier, or commit hash): a header row, then equal-width data rows,
//! looked up by column name so a section's renderer names exactly the
//! columns it wants and tolerates an absent one (`-` in the table) rather
//! than panicking on an index out of range.
//!
//! # T2's `Q*` column
//!
//! T2's break-even point is `Q* = (patch − maintain) / rewind`, where no
//! CSV column is named `maintain`. This module reads it as the
//! per-changed-cell cost paid regardless of pin policy —
//! `t1_staleness_ops.csv`'s Phase A `staleness_apply_median_ns` (one
//! `StalenessUpdate` entry), matching `benches/f1_epoch.rs`'s own docs
//! ("maintenance is paid regardless of the policy") — joined to Phase B's
//! `spread` via the natural pairing `records ↔ full-record`, `uniform ↔
//! k-cells`. This is this report's own reading of an underspecified
//! formula, not a value read verbatim from a column; the rendered table's
//! caption says so, and so does `docs/paper-numbers.md`'s T2 row.
//!
//! # Related files
//!
//! - `src/bin/report.rs` — the CLI: reads `$RRPIR_RESULTS_DIR`, writes
//!   `results/report/{summary.md,tables.tex}`.
//! - `crate::eth_trace` — the same by-name/any-column-order convention,
//!   for one specific trace file rather than every results CSV.

use crate::env::RunMeta;
use crate::error::BenchError;
use std::collections::HashMap;
use std::path::PathBuf;

// ---------------------------------------------------------------------
// Generic CSV table
// ---------------------------------------------------------------------

/// A parsed CSV: a header naming each column, and zero or more data rows of
/// the same width. Columns are looked up by name ([`Row::get`]), never by
/// position — the header's own order is never assumed by a caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

/// One data row of a [`Table`], paired with that table's header for
/// by-name lookup.
#[derive(Clone, Copy, Debug)]
pub struct Row<'a> {
    header: &'a [String],
    fields: &'a [String],
}

impl Table {
    /// Build a table directly from an already-split header and rows (used
    /// for a *derived* table, such as T2, that has no CSV of its own).
    ///
    /// # Constraints
    ///
    /// Every row must have exactly `header.len()` fields; violating this
    /// cannot cause a panic later (`Row::get` bounds-checks via
    /// `position`/indexing into a same-length slice), but a caller should
    /// not build an inconsistent table.
    pub fn new(header: Vec<String>, rows: Vec<Vec<String>>) -> Self {
        Self { header, rows }
    }

    /// Parse `csv`'s first non-blank line as the header and every
    /// following non-blank line as a data row (plain `,`-split, no
    /// quoting — see the module docs for why that matches this crate's own
    /// writer).
    ///
    /// # Errors
    ///
    /// [`BenchError::ReportParseError`] if `csv` has no non-blank line at
    /// all, or a data row's field count differs from the header's.
    pub fn parse(csv: &str) -> Result<Self, BenchError> {
        let mut lines = csv.lines().filter(|l| !l.trim().is_empty());
        let header_line = lines.next().ok_or_else(|| {
            BenchError::ReportParseError("empty input, no header row".to_string())
        })?;
        let header: Vec<String> = header_line
            .split(',')
            .map(|s| s.trim().to_string())
            .collect();

        let mut rows = Vec::new();
        for (i, line) in lines.enumerate() {
            let fields: Vec<String> = line.split(',').map(|s| s.trim().to_string()).collect();
            if fields.len() != header.len() {
                return Err(BenchError::ReportParseError(format!(
                    "row {i}: expected {} fields (matching the header), got {}",
                    header.len(),
                    fields.len()
                )));
            }
            rows.push(fields);
        }
        Ok(Self { header, rows })
    }

    /// Iterate this table's data rows.
    pub fn rows(&self) -> impl Iterator<Item = Row<'_>> {
        let header = self.header.as_slice();
        self.rows.iter().map(move |fields| Row {
            header,
            fields: fields.as_slice(),
        })
    }

    /// Number of data rows (excluding the header).
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether this table has no data rows.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Keep only the rows for which `pred` holds, same header.
    fn filter(&self, pred: impl Fn(&Row<'_>) -> bool) -> Table {
        let kept: Vec<Vec<String>> = self
            .rows()
            .filter(pred)
            .map(|r| r.fields.to_vec())
            .collect();
        Table::new(self.header.clone(), kept)
    }
}

impl<'a> Row<'a> {
    /// The named column's raw text, or `None` if this table has no such
    /// column. An empty field (present but blank, e.g. a Phase-B-only
    /// column on a Phase A row) is returned as `Some("")`, distinct from a
    /// wholly absent column — callers that want "blank or absent" as one
    /// case use [`Row::get_nonempty`].
    pub fn get(&self, name: &str) -> Option<&'a str> {
        self.header
            .iter()
            .position(|h| h == name)
            .map(|i| self.fields[i].as_str())
    }

    /// [`Row::get`], treating a blank field the same as an absent column.
    pub fn get_nonempty(&self, name: &str) -> Option<&'a str> {
        self.get(name).filter(|s| !s.is_empty())
    }

    /// The named column parsed as `f64`; `None` if the column is absent,
    /// blank, or not a valid number (never an error — a derivation that
    /// cannot be computed is skipped, not a reason to fail the report).
    pub fn get_f64(&self, name: &str) -> Option<f64> {
        self.get_nonempty(name).and_then(|s| s.parse::<f64>().ok())
    }
}

// ---------------------------------------------------------------------
// Where the CSVs come from
// ---------------------------------------------------------------------

/// Where [`build_report`] reads a bench's CSV text from, by its basename
/// (e.g. `"t1_lwe_ops"`, no `.csv`). `Ok(None)` means no such file exists
/// (rendered as "not run"); `Err` a real failure reading one that does.
pub trait CsvSource {
    /// Read `bench`'s CSV text, if it exists.
    fn read(&self, bench: &str) -> Result<Option<String>, BenchError>;
}

/// Reads each bench's CSV from `<dir>/<bench>.csv` — the real
/// implementation `src/bin/report.rs` uses, over `crate::csv::results_dir`.
#[derive(Clone, Debug)]
pub struct DirCsvSource {
    dir: PathBuf,
}

impl DirCsvSource {
    /// Read CSVs from `dir` (typically [`crate::csv::results_dir`]).
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }
}

impl CsvSource for DirCsvSource {
    fn read(&self, bench: &str) -> Result<Option<String>, BenchError> {
        let path = self.dir.join(format!("{bench}.csv"));
        match std::fs::read_to_string(&path) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(BenchError::Io(e.to_string())),
        }
    }
}

/// Load and parse `bench`'s table, if its CSV exists.
fn load(source: &dyn CsvSource, bench: &str) -> Result<Option<Table>, BenchError> {
    match source.read(bench)? {
        Some(csv) => Ok(Some(Table::parse(&csv)?)),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------
// Rendering: one generic table renderer, every section names its columns
// ---------------------------------------------------------------------

/// A raw cell's display text: numbers are trimmed to a readable precision
/// (an integral value prints with no decimal point; others to 3 decimals),
/// anything else (identifiers, `true`/`false`, trace/policy names) passes
/// through unchanged. Never used on a column whose exact bit pattern
/// matters (there is no such column in a curated table).
fn fmt_num(raw: &str) -> String {
    match raw.parse::<f64>() {
        Ok(v) if v.is_finite() && v == v.trunc() && v.abs() < 1e15 => format!("{}", v as i64),
        // A ratio or fraction below 0.01 (e.g. `(Q+1)/n` at small `Q`, or
        // `c/(nw)` at small `c`) would print as `0.000`/`0.001` at a fixed
        // three decimals; keep three significant digits instead.
        Ok(v) if v.is_finite() && v != 0.0 && v.abs() < 0.01 => format!("{v:.2e}"),
        Ok(v) if v.is_finite() => format!("{v:.3}"),
        _ => raw.to_string(),
    }
}

/// Render `table` as a GitHub-flavored Markdown table showing only
/// `columns` (`(lookup name, display label)`), in order. A blank or absent
/// field is `-`.
fn markdown_table(columns: &[(&str, &str)], table: &Table) -> String {
    let mut out = String::new();
    out.push('|');
    for (_, label) in columns {
        out.push_str(&format!(" {label} |"));
    }
    out.push_str("\n|");
    for _ in columns {
        out.push_str(" --- |");
    }
    out.push('\n');
    for row in table.rows() {
        out.push('|');
        for (name, _) in columns {
            let cell = match row.get_nonempty(name) {
                Some(raw) => fmt_num(raw).replace('|', "\\|"),
                None => "-".to_string(),
            };
            out.push_str(&format!(" {cell} |"));
        }
        out.push('\n');
    }
    out
}

/// Escape LaTeX's special characters in a plain-text cell or caption.
fn latex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '_' | '%' | '&' | '#' | '$' => {
                out.push('\\');
                out.push(c);
            }
            other => out.push(other),
        }
    }
    out
}

/// Render `table` as a booktabs-style LaTeX table (the paper's own style,
/// `\usepackage{booktabs}`), showing only `columns`, in order.
fn latex_table(caption: &str, label: &str, columns: &[(&str, &str)], table: &Table) -> String {
    let col_spec = "l".repeat(columns.len());
    let mut out = String::new();
    out.push_str("\\begin{table}[t]\n\\centering\n");
    out.push_str(&format!("\\caption{{{}}}\n", latex_escape(caption)));
    out.push_str(&format!("\\label{{{label}}}\n"));
    out.push_str(&format!(
        "\\begin{{tabular}}{{@{{}}{col_spec}@{{}}}}\n\\toprule\n"
    ));
    let header_line: Vec<String> = columns.iter().map(|(_, l)| latex_escape(l)).collect();
    out.push_str(&header_line.join(" & "));
    out.push_str(" \\\\\n\\midrule\n");
    for row in table.rows() {
        let cells: Vec<String> = columns
            .iter()
            .map(|(name, _)| match row.get_nonempty(name) {
                Some(raw) => latex_escape(&fmt_num(raw)),
                None => "-".to_string(),
            })
            .collect();
        out.push_str(&cells.join(" & "));
        out.push_str(" \\\\\n");
    }
    out.push_str("\\bottomrule\n\\end{tabular}\n\\end{table}\n");
    out
}

/// One rendered section: a Markdown fragment and a LaTeX fragment, always
/// non-empty (either a table, an "error reading" line, or a "not run"
/// line) so [`build_report`] can simply concatenate every section.
struct Section {
    markdown: String,
    latex: String,
}

/// The "not run" section for a missing CSV.
fn not_run(id: &str, title: &str, csv_name: &str, script: &str) -> Section {
    Section {
        markdown: format!(
            "### {id} — {title}\n\nnot run (no `results/{csv_name}.csv` yet; run `{script}`).\n\n"
        ),
        latex: format!("% {id} ({title}): not run, no results/{csv_name}.csv yet\n\n"),
    }
}

/// The "error reading this CSV" section for a CSV that exists but failed
/// to parse.
fn parse_error(id: &str, title: &str, csv_name: &str, err: &BenchError) -> Section {
    Section {
        markdown: format!(
            "### {id} — {title}\n\nerror reading `results/{csv_name}.csv`: {err}\n\n"
        ),
        latex: format!("% {id} ({title}): error reading {csv_name}.csv: {err}\n\n"),
    }
}

/// A normal, table-bearing section.
fn table_section(
    id: &str,
    title: &str,
    note: &str,
    label: &str,
    columns: &[(&str, &str)],
    table: &Table,
) -> Section {
    if table.is_empty() {
        return Section {
            markdown: format!("### {id} — {title}\n\n{note}\n\n(no matching rows)\n\n"),
            latex: format!("% {id} ({title}): no matching rows\n\n"),
        };
    }
    let mut markdown = format!("### {id} — {title}\n\n");
    if !note.is_empty() {
        markdown.push_str(note);
        markdown.push_str("\n\n");
    }
    markdown.push_str(&markdown_table(columns, table));
    markdown.push('\n');
    let latex = latex_table(title, &format!("tab:{label}"), columns, table);
    Section { markdown, latex }
}

// ---------------------------------------------------------------------
// Per-ID sections
// ---------------------------------------------------------------------

const N0_COLUMNS: &[(&str, &str)] = &[
    ("lwe_dim", "n"),
    ("num_records", "N"),
    ("record_bits", "record bits"),
    ("hint_mib", "hint (MiB)"),
    ("l_bits", "L (bits)"),
    ("threshold_percent", "threshold %"),
    ("c_times_percent", "c_x %"),
];

fn section_n0(source: &dyn CsvSource) -> Section {
    match load(source, "n0_constants") {
        Ok(Some(t)) => table_section(
            "N0",
            "Analytic constants (Prop. 4.6, Sec. 9)",
            "Sec. 9's archive-size projections (MB/day, GB/week, GB/30 days, months to \
             outgrow the store) are printed by `paper_constants` to stdout only, not stored \
             in this CSV (see `REPRODUCIBILITY.md`).",
            "n0",
            N0_COLUMNS,
            &t,
        ),
        Ok(None) => not_run(
            "N0",
            "Analytic constants (Prop. 4.6, Sec. 9)",
            "n0_constants",
            "scripts/n0-constants.sh",
        ),
        Err(e) => parse_error(
            "N0",
            "Analytic constants (Prop. 4.6, Sec. 9)",
            "n0_constants",
            &e,
        ),
    }
}

const T1_BASE_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("backend", "backend"),
    ("build", "build"),
    ("setup_s", "Setup (s)"),
    ("hint_bytes", "hint (B)"),
    ("query_bytes", "query (B)"),
    ("answer_bytes", "answer (B)"),
    ("query_median_ns", "Query (ns)"),
    ("answer_median_ns", "Answer (ns)"),
    ("answer_gbps_logical", "Answer (GB/s, logical)"),
    ("recover_median_ns", "Recover (ns)"),
    ("recover_prepared_median_ns", "Recover, prepared (ns)"),
];

const T1_PHASE_A_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("backend", "backend"),
    ("update_kind", "update kind"),
    ("entries_per_op", "entries/op"),
    ("apply_batch_median_ns", "DBMutation (ns/op)"),
    ("codec_bytes_per_entry", "codec (B/entry)"),
    ("fixed_width_bits_per_entry", "L (bits/entry)"),
    ("staleness_apply_median_ns", "StalenessUpdate (ns/entry)"),
    ("staleness_apply_into_support", "... into |supp F|"),
];

const T1_PHASE_B_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("backend", "backend"),
    ("build", "build"),
    ("spread", "spread"),
    ("c", "c"),
    (
        "rewind_restricted_ns_per_cell",
        "Rewind, restricted (ns/cell)",
    ),
    ("rewind_full_ns_per_cell", "Rewind, full (ns/cell)"),
    ("replay_median_ns", "Replay (ns)"),
    ("lazy_full_ns_per_cell", "lazy correction, full (ns/cell)"),
    (
        "lazy_restricted_ns_per_cell",
        "lazy correction, restricted (ns/cell)",
    ),
    ("patch_ns_per_cell", "patch, client (ns/cell)"),
    (
        "service_patch_ns_per_cell",
        "patch, server service (ns/cell)",
    ),
    (
        "repair_ns_per_cell_per_pair",
        "prepared-pair repair (ns/cell/pair)",
    ),
    ("theta_time_full", "θ (patch/Rewind, full)"),
    ("theta_time_restricted", "θ (patch/Rewind, restricted)"),
    ("theta_time_lazy_full", "θ (patch/lazy, full)"),
];

fn section_t1(source: &dyn CsvSource) -> Section {
    let base = match load(source, "t1_lwe_ops") {
        Ok(Some(t)) => table_section(
            "T1a",
            "Table 1, base scheme (Sec. 8.1)",
            "",
            "t1-base",
            T1_BASE_COLUMNS,
            &t,
        ),
        Ok(None) => not_run(
            "T1a",
            "Table 1, base scheme (Sec. 8.1)",
            "t1_lwe_ops",
            "scripts/t1-costs.sh",
        ),
        Err(e) => parse_error("T1a", "Table 1, base scheme (Sec. 8.1)", "t1_lwe_ops", &e),
    };
    let staleness = match load(source, "t1_staleness_ops") {
        Ok(Some(t)) => {
            let phase_a = t.filter(|r| r.get_nonempty("update_kind").is_some());
            let phase_b = t.filter(|r| r.get_nonempty("spread").is_some());
            let a = table_section(
                "T1b",
                "Table 1, per-op/entry cost (Sec. 8.1)",
                "",
                "t1-staleness-a",
                T1_PHASE_A_COLUMNS,
                &phase_a,
            );
            let b = table_section(
                "T1c",
                "Table 1, cost vs. staleness c (Sec. 8.1)",
                "",
                "t1-staleness-b",
                T1_PHASE_B_COLUMNS,
                &phase_b,
            );
            Section {
                markdown: a.markdown + &b.markdown,
                latex: a.latex + &b.latex,
            }
        }
        Ok(None) => not_run(
            "T1b/T1c",
            "Table 1, staleness-update costs (Sec. 8.1)",
            "t1_staleness_ops",
            "scripts/t1-costs.sh",
        ),
        Err(e) => parse_error(
            "T1b/T1c",
            "Table 1, staleness-update costs (Sec. 8.1)",
            "t1_staleness_ops",
            &e,
        ),
    };
    Section {
        markdown: base.markdown + &staleness.markdown,
        latex: base.latex + &staleness.latex,
    }
}

const T2_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("backend", "backend"),
    ("build", "build"),
    ("spread", "spread"),
    ("c", "c"),
    ("patch_ns_per_cell", "patch (ns/cell)"),
    (
        "rewind_restricted_ns_per_cell",
        "Rewind, restricted (ns/cell)",
    ),
    ("rewind_full_ns_per_cell", "Rewind, full (ns/cell)"),
    ("ratio_restricted", "patch/Rewind, restricted"),
    ("ratio_full", "patch/Rewind, full"),
    ("maintain_ns_per_cell", "maintain (ns/cell, see caption)"),
    ("q_star", "Q*, restricted Rewind"),
    ("q_star_full", "Q*, full Rewind"),
    ("n_minus_1", "n-1"),
];

/// `spread=records` pairs with Phase A's `update_kind=full-record` (both
/// change whole records); `spread=uniform` pairs with `k-cells` (both
/// change arbitrary individual cells) — see the module docs' "T2's
/// interpretation" section.
fn maintain_update_kind_for_spread(spread: &str) -> &'static str {
    if spread == "records" {
        "full-record"
    } else {
        "k-cells"
    }
}

fn opt_f64_to_field(v: Option<f64>) -> String {
    v.map(|x| x.to_string()).unwrap_or_default()
}

/// Derive T2 (Rewind vs. patch) from `t1_staleness_ops.csv`'s own rows —
/// see the module docs for the exact formulas and the `Q*`/`maintain`
/// caveat.
fn derive_t2(staleness: &Table) -> Table {
    let mut maintain: HashMap<(String, String, String, String), f64> = HashMap::new();
    for row in staleness.rows() {
        if let (Some(update_kind), Some(v)) = (
            row.get_nonempty("update_kind"),
            row.get_f64("staleness_apply_median_ns"),
        ) {
            let key = (
                row.get("config").unwrap_or_default().to_string(),
                row.get("backend").unwrap_or_default().to_string(),
                row.get_nonempty("build").unwrap_or("baseline").to_string(),
                update_kind.to_string(),
            );
            maintain.insert(key, v);
        }
    }

    let header: Vec<String> = T2_COLUMNS
        .iter()
        .map(|(name, _)| (*name).to_string())
        .collect();
    let mut rows = Vec::new();
    for row in staleness.rows() {
        let Some(spread) = row.get_nonempty("spread") else {
            continue;
        };
        let config = row.get("config").unwrap_or_default().to_string();
        let backend = row.get("backend").unwrap_or_default().to_string();
        let patch = row.get_f64("patch_ns_per_cell");
        let restricted = row.get_f64("rewind_restricted_ns_per_cell");
        let full = row.get_f64("rewind_full_ns_per_cell");
        let lwe_dim = row.get_f64("lwe_dim");

        let ratio_restricted = match (patch, restricted) {
            (Some(p), Some(r)) if r != 0.0 => Some(p / r),
            _ => None,
        };
        let ratio_full = match (patch, full) {
            (Some(p), Some(f)) if f != 0.0 => Some(p / f),
            _ => None,
        };
        let update_kind = maintain_update_kind_for_spread(spread);
        let build = row.get_nonempty("build").unwrap_or("baseline").to_string();
        let maintain_v = maintain
            .get(&(
                config.clone(),
                backend.clone(),
                build.clone(),
                update_kind.to_string(),
            ))
            .copied();
        let q_star = match (patch, maintain_v, restricted) {
            (Some(p), Some(m), Some(r)) if r != 0.0 && p > m => Some((p - m) / r),
            _ => None,
        };
        let q_star_full = match (patch, maintain_v, full) {
            (Some(p), Some(m), Some(f)) if f != 0.0 && p > m => Some((p - m) / f),
            _ => None,
        };
        let n_minus_1 = lwe_dim.map(|n| n - 1.0);

        rows.push(vec![
            config,
            backend,
            build,
            spread.to_string(),
            row.get("c").unwrap_or_default().to_string(),
            opt_f64_to_field(patch),
            opt_f64_to_field(restricted),
            opt_f64_to_field(full),
            opt_f64_to_field(ratio_restricted),
            opt_f64_to_field(ratio_full),
            opt_f64_to_field(maintain_v),
            opt_f64_to_field(q_star),
            opt_f64_to_field(q_star_full),
            opt_f64_to_field(n_minus_1),
        ]);
    }
    Table::new(header, rows)
}

const T2_NOTE: &str = "Derived from `t1_staleness_ops.csv` (no CSV of its own). \"patch/Rewind\" \
is the paper's `n` vs. `1` per-cell price ratio (§2.3, §4.5). The paper counts multiply-adds; \
this measures wall-clock, which also reflects memory access. Since the hint went column-major \
(#16), the patch's `n` multiply-adds per changed cell are one contiguous, vectorizable axpy, \
while full Rewind's one multiply-add per cell is a scattered access, so *full*'s measured ratio \
is expected below `n` (and its `Q*` below `n−1`). *restricted* can land above `n` when `ℓ>1` \
(SimplePIR): it multiplies only the entries of `F` in `cols(i)` (about `1/ℓ` of them) and skips \
the other records whole, so its cost per changed cell can fall far below one multiply-add — the \
paper's \"at most `c`\" is an upper bound. *restricted* is the client's \
real, shipped Rewind path (`Client::finish`), *full* is shown alongside for context. \
`Q*` is shown for both Rewind variants: *restricted* is what a client that runs \
Rewind itself pays, *full* matches the paper's \"at most `c` per query\" (and server-side \
Rewind). `patch_ns_per_cell` and both Rewind columns are priced per the same denominator — the staleness \
`c` (changed cells \
of `F`) at that row, never a per-operation count — so each ratio is genuinely patch time / \
Rewind time for the *same* `F` (an earlier bug priced restricted Rewind per the op count it \
returns instead, an incomparable denominator once that count stopped tracking `c`; see \
`rrpir_uipir::rewind`'s module docs). `Q*` reads the \
plan's `maintain` term as the per-cell `StalenessUpdate` cost paid regardless of pin policy — \
this report's own interpretation of an underspecified formula, not a literal column; see the \
module docs of `rrpir_bench::report` and this ID's row in `docs/paper-numbers.md`.";

fn section_t2(source: &dyn CsvSource) -> Section {
    match load(source, "t1_staleness_ops") {
        Ok(Some(t)) => {
            let derived = derive_t2(&t);
            table_section(
                "T2",
                "Rewind vs. patch (§2.3, §4.5, §8.1)",
                T2_NOTE,
                "t2",
                T2_COLUMNS,
                &derived,
            )
        }
        Ok(None) => not_run(
            "T2",
            "Rewind vs. patch (§2.3, §4.5, §8.1)",
            "t1_staleness_ops",
            "scripts/t1-costs.sh",
        ),
        Err(e) => parse_error(
            "T2",
            "Rewind vs. patch (§2.3, §4.5, §8.1)",
            "t1_staleness_ops",
            &e,
        ),
    }
}

/// The builds `t1_lwe_ops`/`t1_staleness_ops` rows carry, in the order the
/// side-by-side table shows them (`baseline`, `v3`, `v4`, then any other tag
/// alphabetically). A CSV with no `build` column is one `baseline` build.
fn builds_in(tables: &[&Table]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for t in tables {
        for row in t.rows() {
            let b = row.get_nonempty("build").unwrap_or("baseline").to_string();
            if !found.contains(&b) {
                found.push(b);
            }
        }
    }
    let rank = |b: &str| ["baseline", "v3", "v4"].iter().position(|x| *x == b);
    found.sort_by(|a, b| match (rank(a), rank(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    });
    found
}

/// Per-cell quantities of T1 phase B shown per build, `(csv column, label)`.
const BUILD_STALENESS_METRICS: &[(&str, &str)] = &[
    ("patch_ns_per_cell", "patch (ns/cell)"),
    ("rewind_full_ns_per_cell", "Rewind, full (ns/cell)"),
    (
        "rewind_restricted_ns_per_cell",
        "Rewind, restricted (ns/cell)",
    ),
    ("lazy_full_ns_per_cell", "lazy correction, full (ns/cell)"),
];

/// Base-scheme quantities of `t1_lwe_ops` shown per build.
const BUILD_BASE_METRICS: &[(&str, &str)] = &[
    ("answer_median_ns", "Answer (ns)"),
    ("answer_gbps_logical", "Answer (GB/s, logical)"),
    ("recover_median_ns", "Recover (ns)"),
];

/// Pivot `table` to one row per `key_cols` value (at its largest `c`, if a
/// `c` column exists) with `metrics` once per build side by side. Returns
/// the pivoted table and its `(column, label)` list.
fn pivot_builds(
    table: &Table,
    key_cols: &[&str],
    metrics: &[(&str, &str)],
    builds: &[String],
) -> (Table, Vec<(String, String)>) {
    use std::collections::BTreeMap;
    type Cell = BTreeMap<(String, String), String>; // (build, metric) -> value
    let mut groups: BTreeMap<Vec<String>, (f64, Cell)> = BTreeMap::new();
    for row in table.rows() {
        if key_cols.contains(&"spread") && row.get_nonempty("spread").is_none() {
            continue; // a Phase A row
        }
        let key: Vec<String> = key_cols
            .iter()
            .map(|c| {
                row.get("*").map_or_else(String::new, |_| String::new())
                    + row.get(c).unwrap_or_default()
            })
            .collect();
        let c = row.get_f64("c").unwrap_or(0.0);
        let build = row.get_nonempty("build").unwrap_or("baseline").to_string();
        let entry = groups
            .entry(key)
            .or_insert((f64::NEG_INFINITY, BTreeMap::new()));
        if c > entry.0 {
            entry.0 = c;
            entry.1.clear();
        }
        if c == entry.0 {
            for (m, _) in metrics {
                if let Some(v) = row.get_nonempty(m) {
                    entry
                        .1
                        .insert((build.clone(), (*m).to_string()), v.to_string());
                }
            }
        }
    }
    let mut cols: Vec<(String, String)> = key_cols
        .iter()
        .map(|c| ((*c).to_string(), (*c).to_string()))
        .collect();
    if table.rows().any(|r| r.get("c").is_some()) {
        cols.push(("c".to_string(), "c".to_string()));
    }
    for (m, label) in metrics {
        for b in builds {
            cols.push((format!("{m}__{b}"), format!("{label} [{b}]")));
        }
    }
    let header: Vec<String> = cols.iter().map(|(n, _)| n.clone()).collect();
    let has_c = header.iter().any(|h| h == "c");
    let rows = groups
        .into_iter()
        .map(|(key, (c, cell))| {
            let mut r = key;
            if has_c {
                r.push(c.to_string());
            }
            for (m, _) in metrics {
                for b in builds {
                    r.push(
                        cell.get(&((*b).clone(), (*m).to_string()))
                            .cloned()
                            .unwrap_or_default(),
                    );
                }
            }
            r
        })
        .collect();
    (Table::new(header, rows), cols)
}

/// T1d: patch, Rewind, the lazy correction and Answer per build (`baseline`,
/// `v3`, `v4`; `scripts/build-variants.sh`) side by side.
fn section_builds(source: &dyn CsvSource) -> Section {
    const TITLE: &str = "Build variants: patch, Rewind, lazy, Answer (SSE2 / AVX2 / AVX-512)";
    let staleness = match load(source, "t1_staleness_ops") {
        Ok(t) => t,
        Err(e) => return parse_error("T1d", TITLE, "t1_staleness_ops", &e),
    };
    let base = match load(source, "t1_lwe_ops") {
        Ok(t) => t,
        Err(e) => return parse_error("T1d", TITLE, "t1_lwe_ops", &e),
    };
    if staleness.is_none() && base.is_none() {
        return not_run(
            "T1d",
            TITLE,
            "t1_staleness_ops",
            "scripts/build-variants.sh",
        );
    }
    let tables: Vec<&Table> = staleness.iter().chain(base.iter()).collect();
    let builds = builds_in(&tables);
    if builds.len() < 2 {
        return Section {
            markdown: format!(
                "### T1d — {TITLE}\n\nonly one build ({}) in the CSVs; run \
                 `scripts/build-variants.sh` for the `v3`/`v4` builds (x86-64 hosts only).\n\n",
                builds.join(", ")
            ),
            latex: format!("% T1d ({TITLE}): only one build in the CSVs\n\n"),
        };
    }
    let note = "One row per (config, backend, spread) at its largest staleness `c`, one column per \
        quantity and build. The three builds are the same code compiled with different `RUSTFLAGS` \
        (no `unsafe`, no intrinsics): `baseline` x86-64 (SSE2), `v3` x86-64-v3 (AVX2), `v4` \
        x86-64-v4 (AVX-512).";
    let mut markdown = String::new();
    let mut latex = String::new();
    if let Some(t) = &staleness {
        let (pivot, cols) = pivot_builds(
            t,
            &["config", "backend", "spread"],
            BUILD_STALENESS_METRICS,
            &builds,
        );
        let cols_ref: Vec<(&str, &str)> =
            cols.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let s = table_section("T1d", TITLE, note, "t1d", &cols_ref, &pivot);
        markdown.push_str(&s.markdown);
        latex.push_str(&s.latex);
    }
    if let Some(t) = &base {
        let (pivot, cols) = pivot_builds(t, &["config", "backend"], BUILD_BASE_METRICS, &builds);
        let cols_ref: Vec<(&str, &str)> =
            cols.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let s = table_section(
            "T1d",
            "Build variants: Answer and Recover",
            "",
            "t1d-base",
            &cols_ref,
            &pivot,
        );
        markdown.push_str(&s.markdown);
        latex.push_str(&s.latex);
    }
    Section { markdown, latex }
}

const F1_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("backend", "backend"),
    ("workload", "workload"),
    ("strategy", "strategy"),
    ("theta", "θ"),
    ("q", "Q"),
    ("client_total_median_ns", "client total (ns)"),
    ("strategy_median_ns", "maintenance+patch (ns)"),
    ("close_median_ns", "closing move (ns)"),
    ("pin_moves", "pin moves"),
    ("settled_cells", "settled cells"),
    ("ratio_vs_patch_every_batch", "time ratio"),
    ("op_ratio_vs_patch_every_batch", "op ratio"),
    ("paper_bound_q_plus_1_over_n", "(Q+1)/n bound"),
    (
        "ratio_with_close_vs_patch_every_batch",
        "time ratio, whole epoch",
    ),
    (
        "op_ratio_with_close_vs_patch_every_batch",
        "op ratio, whole epoch",
    ),
];

const F1_NOTE: &str = "Ratios are against `patch-every-batch` (prior work written directly: the entries go \
straight to the patch, no `F`) at the same workload and `Q`; `patch-every-batch-via-f` is the old \
through-`F` variant. `per-cell-be` is the per-cell rule `BE(θ)`. \
*time ratio* divides median wall-clock; *op ratio* divides exact multiply-add/addition counts \
(`maintain+rewind+patch`) -- only the op ratio is in the unit of the paper's `(Q+1)/n` bound \
(§2.3). The plain columns stop \"until the pin moves\"; the *whole epoch* columns add a closing \
pin move (a patch of whatever `F` is left) to every strategy (§4.5).";

fn section_f1(source: &dyn CsvSource) -> Section {
    match load(source, "f1_epoch") {
        Ok(Some(t)) => table_section(
            "F1",
            "Client work over an epoch vs. Q (§4.5, §8.2)",
            F1_NOTE,
            "f1",
            F1_COLUMNS,
            &t,
        ),
        Ok(None) => not_run(
            "F1",
            "Client work over an epoch vs. Q (§4.5, §8.2)",
            "f1_epoch",
            "scripts/f1-epoch.sh",
        ),
        Err(e) => parse_error(
            "F1",
            "Client work over an epoch vs. Q (§4.5, §8.2)",
            "f1_epoch",
            &e,
        ),
    }
}

const F2_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("backend", "backend"),
    ("build", "build"),
    ("spread", "spread"),
    ("c", "c"),
    ("c_over_nw", "c/(nw)"),
    ("query_median_ns", "Query (ns)"),
    ("rewind_restricted_median_ns", "Rewind, restricted (ns)"),
    ("rewind_full_median_ns", "Rewind, full (ns)"),
    ("recover_median_ns", "Recover (ns)"),
    ("replay_median_ns", "Replay (ns)"),
    ("client_total_ns", "client total (ns)"),
    ("lazy_full_median_ns", "lazy decode, full (ns)"),
    ("lazy_restricted_median_ns", "lazy decode, restricted (ns)"),
    ("client_total_lazy_ns", "client total, lazy (ns)"),
];

fn section_f2(source: &dyn CsvSource) -> Section {
    match load(source, "f2_staleness_curve") {
        Ok(Some(t)) => table_section(
            "F2",
            "Per-query client cost vs. staleness c (§8.1)",
            "",
            "f2",
            F2_COLUMNS,
            &t,
        ),
        Ok(None) => not_run(
            "F2",
            "Per-query client cost vs. staleness c (§8.1)",
            "f2_staleness_curve",
            "scripts/f2-staleness.sh",
        ),
        Err(e) => parse_error(
            "F2",
            "Per-query client cost vs. staleness c (§8.1)",
            "f2_staleness_curve",
            &e,
        ),
    }
}

const T3_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("backend", "backend"),
    ("window", "window W"),
    ("phase", "phase"),
    ("target_label", "target"),
    ("target_t", "t"),
    ("finish_as_of_median_ns", "finish as-of (ns)"),
    ("finish_current_median_ns", "finish current (ns)"),
    ("as_of_step_median_ns", "as-of step (ns)"),
    ("as_of_extra_ns", "as-of minus current (ns)"),
    ("server_answer_median_ns", "server answer (ns)"),
    ("history_median_ns", "history (ns)"),
    ("history_versions", "history versions"),
    (
        "archive_encoded_bytes_per_version",
        "archive codec (B/version)",
    ),
    (
        "fixed_width_bytes_per_version",
        "archive fixed-width (B/version)",
    ),
];

fn section_t3(source: &dyn CsvSource) -> Section {
    match load(source, "t3_timetravel") {
        Ok(Some(t)) => table_section(
            "T3",
            "Time travel (§6, Def. 3.6, Thm 6.1)",
            "`server_answer_median_ns`/`query_bytes`/`answer_bytes` are t-independent by \
             construction (Def. 3.6's efficiency clause): the same one query/answer pair is \
             reused for every row of a config.",
            "t3",
            T3_COLUMNS,
            &t,
        ),
        Ok(None) => not_run(
            "T3",
            "Time travel (§6, Def. 3.6, Thm 6.1)",
            "t3_timetravel",
            "scripts/t3-timetravel.sh",
        ),
        Err(e) => parse_error(
            "T3",
            "Time travel (§6, Def. 3.6, Thm 6.1)",
            "t3_timetravel",
            &e,
        ),
    }
}

const T4_OP_KIND_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("backend", "backend"),
    ("op_kind", "op"),
    ("entries_per_op", "entries/op"),
    ("fill_live", "live slots"),
    ("fill_capacity", "capacity"),
    ("server_apply_median_ns", "server apply (ns)"),
    ("client_apply_median_ns", "client apply (ns)"),
];

const T4_RESIZE_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("backend", "backend"),
    ("resize_start_capacity", "start capacity"),
    ("resize_final_capacity", "final capacity"),
    ("resizes", "resizes"),
    ("inserts", "inserts"),
    ("setup_work_madds_total", "Setup work (mult-adds, counted)"),
    ("setup_s_total", "Setup time (s)"),
    (
        "amortized_madds_per_insert",
        "amortized mult-adds/insert (counted)",
    ),
    ("nw", "nw"),
    ("amortized_ratio", "amortized/(nw)"),
];

const T4_APPEND_ROWS_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("backend", "backend"),
    ("grow_start_capacity", "start capacity"),
    ("grow_old_rows", "old rows"),
    ("grow_new_rows", "new rows"),
    ("grow_server_ns", "server grow (ns)"),
    ("grow_client_ns", "client grow (ns)"),
    ("grow_bytes_appended", "bytes appended"),
    ("grow_setup_work_madds", "Setup work (mult-adds)"),
    ("hint_unchanged", "hint bit-identical"),
];

fn section_t4(source: &dyn CsvSource) -> Section {
    match load(source, "t4_incremental") {
        Ok(Some(t)) => {
            let op_kind = t.filter(|r| r.get("row_kind") == Some("op-kind"));
            let resize = t.filter(|r| r.get("row_kind") == Some("resize"));
            let append = t.filter(|r| r.get("row_kind") == Some("append-rows"));
            let a = table_section(
                "T4a",
                "Incremental op throughput, 90% fill (§5)",
                "",
                "t4-op-kind",
                T4_OP_KIND_COLUMNS,
                &op_kind,
            );
            let b = table_section(
                "T4b",
                "Resizing by doubling, amortized (Prop. 5.2)",
                "",
                "t4-resize",
                T4_RESIZE_COLUMNS,
                &resize,
            );
            let c = table_section(
                "T4c",
                "Growth without a new hint (Rem. 5.3)",
                "",
                "t4-append-rows",
                T4_APPEND_ROWS_COLUMNS,
                &append,
            );
            Section {
                markdown: a.markdown + &b.markdown + &c.markdown,
                latex: a.latex + &b.latex + &c.latex,
            }
        }
        Ok(None) => not_run(
            "T4",
            "Incremental index PIR (§5)",
            "t4_incremental",
            "scripts/t4-incremental.sh",
        ),
        Err(e) => parse_error("T4", "Incremental index PIR (§5)", "t4_incremental", &e),
    }
}

const T5_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("lwe_dim", "n"),
    ("records_per_row", "ℓ"),
    ("touch", "touch"),
    ("trace", "trace"),
    ("policy", "policy"),
    ("theta", "θ"),
    ("semantics", "semantics"),
    ("queries", "queries"),
    ("first_move_query", "first move (query #)"),
    ("moves", "moves"),
    ("maintain_entries", "F entries"),
    ("rewind_ops", "rewind cells"),
    ("settled_cells", "settled cells"),
    ("peak_support", "peak |supp F|"),
    ("total_madds", "total (madds)"),
    ("opt_cell_madds", "per-cell OPT"),
    ("opt_whole_madds", "whole-state OPT"),
    ("ratio_cell_opt", "ratio / per-cell OPT"),
    ("ratio_whole_opt", "ratio / whole-state OPT"),
];

fn section_t5(source: &dyn CsvSource) -> Section {
    match load(source, "t5_pin_policy") {
        Ok(Some(t)) => table_section(
            "T5",
            "Pin policy vs. offline optimum (§8.2)",
            "",
            "t5",
            T5_COLUMNS,
            &t,
        ),
        Ok(None) => not_run(
            "T5",
            "Pin policy vs. offline optimum (§8.2)",
            "t5_pin_policy",
            "scripts/t5-pin-policy.sh",
        ),
        Err(e) => parse_error(
            "T5",
            "Pin policy vs. offline optimum (§8.2)",
            "t5_pin_policy",
            &e,
        ),
    }
}

const T6_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("store_slots", "store slots"),
    ("scaled_from_slots", "deployment slots"),
    ("fill_fraction", "fill"),
    ("blocks_replayed", "blocks replayed"),
    ("mean_entries_per_block", "mean entries/block"),
    ("mean_codec_bytes_per_block", "mean codec B/block"),
    (
        "mean_touched_cells_cans_per_block",
        "CANS touched cells/block",
    ),
    ("entries_ratio_vs_cans", "entries ratio vs. CANS"),
    ("bytes_ratio_vs_cans", "bytes ratio vs. CANS"),
    ("archive_codec_bytes_1day", "archive B/day"),
    ("archive_codec_bytes_1week", "archive B/week"),
    ("archive_codec_bytes_30days", "archive B/30 days"),
    ("hint_bytes", "hint (B)"),
    ("query_median_ns", "Query (ns)"),
    ("server_answer_median_ns", "server Answer (ns)"),
    ("t_k", "t=k"),
    ("finish_as_of_k_median_ns", "finish as-of, t=k (ns)"),
    ("t_k_minus_100", "t=mid"),
    (
        "finish_as_of_k_minus_100_median_ns",
        "finish as-of, t=mid (ns)",
    ),
    ("t_floor", "t=floor"),
    ("finish_as_of_floor_median_ns", "finish as-of, t=floor (ns)"),
    ("history_median_ns", "history (ns)"),
    ("history_versions", "history versions"),
];

fn section_t6(source: &dyn CsvSource) -> Section {
    match load(source, "t6_eth") {
        Ok(Some(t)) => table_section(
            "T6",
            "eth_getBalance across history (§9)",
            "One row per replayed `--config`/`--slots` combination; per-block detail (up to \
             959 rows) is in `results/t6_eth_blocks.csv`, not reproduced here. `t=mid` is \
             `k - min(100, k/3)`, chosen to stay distinct from `t=floor` even at a small \
             dev-preset window.",
            "t6",
            T6_COLUMNS,
            &t,
        ),
        Ok(None) => not_run(
            "T6",
            "eth_getBalance across history (§9)",
            "t6_eth",
            "scripts/t6-eth.sh",
        ),
        Err(e) => parse_error("T6", "eth_getBalance across history (§9)", "t6_eth", &e),
    }
}

const T7_OPS_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("trace", "trace"),
    ("lwe_dim", "n"),
    ("records_per_row", "ℓ"),
    ("k_cells", "k"),
    ("q_per_day", "Q/day"),
    ("policy", "policy"),
    ("theta", "θ"),
    ("maintain_per_day", "F entries/day"),
    ("rewind_per_day", "rewind cells/day"),
    ("settled_per_day", "settled cells/day"),
    ("madds_per_day", "madds/day"),
    ("ns_per_day", "ns/day"),
    ("peak_support", "peak |supp F|"),
    ("ratio_cell_opt", "ratio / per-cell OPT"),
    ("ratio_whole_opt", "ratio / whole-state OPT"),
    ("ratio_cell_opt_ns", "ratio / per-cell OPT (time)"),
];

const T7_CLOCK_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("build", "build"),
    ("trace", "trace"),
    ("days", "days"),
    ("q_per_day", "Q/day"),
    ("strategy", "strategy"),
    ("theta", "θ"),
    ("maintain_s_per_day", "maintain (s/day)"),
    ("rewind_s_per_day", "rewind+recover (s/day)"),
    ("settle_s_per_day", "settle/patch (s/day)"),
    ("total_s_per_day", "total (s/day)"),
    ("settled_cells", "settled cells"),
    ("rewind_cells", "rewind cells"),
    ("decodes_checked", "decodes checked"),
];

const T7_ARCHIVE_COLUMNS: &[(&str, &str)] = &[
    ("config", "config"),
    ("build", "build"),
    ("window_label", "window"),
    ("window_blocks", "blocks"),
    ("entries_per_block", "entries/block"),
    ("codec_bytes_per_block", "codec B/block"),
    ("codec_bytes_per_entry", "codec B/changed cell"),
    ("fixed_width_bytes_per_entry", "fixed-width B/changed cell"),
    ("index_points", "index points"),
    ("index_payload_bytes", "index payload (B)"),
    ("index_rss_delta_bytes", "process RSS growth (B)"),
    ("probe", "probe"),
    ("probe_changes", "probe record: blocks changed"),
    ("as_of_oldest_median_ns", "as-of, oldest (ns)"),
    ("as_of_mid_median_ns", "as-of, middle (ns)"),
    ("as_of_current_median_ns", "as-of, current (ns)"),
];

fn section_t7(source: &dyn CsvSource) -> Section {
    const TITLE: &str = "Real-trace workload (§9)";
    let mut out = Section {
        markdown: String::new(),
        latex: String::new(),
    };
    let mut push = |s: Section| {
        out.markdown.push_str(&s.markdown);
        out.latex.push_str(&s.latex);
    };
    push(match load(source, "t7_trace") {
        Ok(Some(t)) => table_section(
            "T7a",
            &format!("{TITLE}: policies, ops mode"),
            "Exact counts, no LWE: one account is one record, a balance change rewrites its `k` \
             cells (counts are per-account counters times `k`). Per-cell rows use the stale-until-settled \
             (cancel-free) model, whole-state rows net semantics; `-` = not computed (the whole-state optimum \
             is `O(T^2)`). See `docs/t7-trace.md`.",
            "t7",
            T7_OPS_COLUMNS,
            &t,
        ),
        Ok(None) => not_run("T7a", TITLE, "t7_trace", "scripts/t7-trace.sh"),
        Err(e) => parse_error("T7a", TITLE, "t7_trace", &e),
    });
    push(match load(source, "t7_clock") {
        Ok(Some(t)) => table_section(
            "T7b",
            &format!("{TITLE}: client clock"),
            "The real client and server at a paper config, account id mod `N`; client seconds per \
             simulated day split into maintain (`apply_transcript`), rewind (Rewind + Recover + \
             Replay) and settle (patches; under the per-cell rule, the part of a query's time \
             beyond the same decode on the settled client). Every decode is checked against a \
             shadow database.",
            "t7-clock",
            T7_CLOCK_COLUMNS,
            &t,
        ),
        Ok(None) => not_run("T7b", TITLE, "t7_clock", "scripts/t7-trace.sh --mode clock"),
        Err(e) => parse_error("T7b", TITLE, "t7_clock", &e),
    });
    push(match load(source, "t7_archive") {
        Ok(Some(t)) => table_section(
            "T7c",
            &format!("{TITLE}: version archive"),
            "Bytes of the version archive per block and per changed cell, the client index's \
             size (one stored point per changed cell; the payload is a lower bound, the RSS growth \
             a measurement where the platform exposes it) and the as-of latency for the oldest \
             version of each window (1 hour, 1 day, 1 week of blocks), its middle and the current \
             version, for the record changed in the most blocks and a typical account.",
            "t7-archive",
            T7_ARCHIVE_COLUMNS,
            &t,
        ),
        Ok(None) => not_run(
            "T7c",
            TITLE,
            "t7_archive",
            "scripts/t7-trace.sh --mode archive",
        ),
        Err(e) => parse_error("T7c", TITLE, "t7_archive", &e),
    });
    out
}

// ---------------------------------------------------------------------
// Top-level report
// ---------------------------------------------------------------------

/// The generated report: Markdown (`results/report/summary.md`) and LaTeX
/// (`results/report/tables.tex`).
pub struct Report {
    /// The full Markdown report, one section per ID.
    pub markdown: String,
    /// The full LaTeX report (booktabs tables, `\input`-able into the
    /// paper), one table per ID that has data, a comment line for one that
    /// does not.
    pub latex: String,
}

/// Build the whole report from every CSV `source` has. Never fails and
/// never panics: a missing CSV renders as "not run", a malformed one as an
/// inline error, for that section only.
pub fn build_report(source: &dyn CsvSource, meta: &RunMeta) -> Report {
    let mut markdown = format!(
        "# rrpir-bench report\n\nGenerated from commit `{}` on `{}`. One section per \
         paper-number ID (`docs/paper-numbers.md`); see `REPRODUCIBILITY.md` for how each \
         CSV was produced and what is scaled.\n\n",
        meta.git_commit, meta.machine
    );
    let mut latex = format!(
        "% rrpir-bench report tables -- generated from commit {} on {}.\n\
         % One table per paper-number ID; see docs/paper-numbers.md and REPRODUCIBILITY.md.\n\n",
        meta.git_commit, meta.machine
    );

    for section in [
        section_n0(source),
        section_t1(source),
        section_t2(source),
        section_builds(source),
        section_f1(source),
        section_f2(source),
        section_t3(source),
        section_t4(source),
        section_t5(source),
        section_t6(source),
        section_t7(source),
    ] {
        markdown.push_str(&section.markdown);
        latex.push_str(&section.latex);
    }

    Report { markdown, latex }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed set of `(bench, csv)` pairs — the test double for
    /// [`CsvSource`], so every test below is a pure function of small
    /// inline strings, never the filesystem.
    struct MemorySource<'a>(&'a [(&'a str, &'a str)]);

    impl CsvSource for MemorySource<'_> {
        fn read(&self, bench: &str) -> Result<Option<String>, BenchError> {
            Ok(self
                .0
                .iter()
                .find(|(name, _)| *name == bench)
                .map(|(_, csv)| (*csv).to_string()))
        }
    }

    // -- Table -----------------------------------------------------------

    #[test]
    fn table_parse_reads_by_name_in_any_column_order() {
        let t = Table::parse("b,a\n2,1\n4,3\n").unwrap();
        assert_eq!(t.len(), 2);
        let rows: Vec<_> = t.rows().collect();
        assert_eq!(rows[0].get("a"), Some("1"));
        assert_eq!(rows[0].get("b"), Some("2"));
        assert_eq!(rows[1].get("a"), Some("3"));
    }

    #[test]
    fn table_parse_skips_blank_lines() {
        let t = Table::parse("a,b\n\n1,2\n\n3,4\n\n").unwrap();
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn table_parse_rejects_empty_input() {
        assert!(matches!(
            Table::parse(""),
            Err(BenchError::ReportParseError(_))
        ));
    }

    #[test]
    fn table_parse_rejects_a_short_row() {
        let err = Table::parse("a,b,c\n1,2\n").unwrap_err();
        assert!(matches!(err, BenchError::ReportParseError(_)));
    }

    #[test]
    fn row_get_distinguishes_absent_from_blank() {
        let t = Table::parse("a,b\n1,\n").unwrap();
        let row = t.rows().next().unwrap();
        assert_eq!(row.get("b"), Some(""));
        assert_eq!(row.get_nonempty("b"), None);
        assert_eq!(row.get("c"), None);
    }

    #[test]
    fn row_get_f64_parses_or_skips() {
        let t = Table::parse("a\n1.5\nnot-a-number\n\n").unwrap();
        let rows: Vec<_> = t.rows().collect();
        assert_eq!(rows[0].get_f64("a"), Some(1.5));
        assert_eq!(rows[1].get_f64("a"), None);
        assert_eq!(rows[0].get_f64("nope"), None);
    }

    #[test]
    fn table_filter_keeps_the_header() {
        let t = Table::parse("k,v\nx,1\ny,2\n").unwrap();
        let filtered = t.filter(|r| r.get("k") == Some("y"));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered.rows().next().unwrap().get("v"), Some("2"));
    }

    // -- Formatting --------------------------------------------------------

    #[test]
    fn fmt_num_trims_integral_floats_and_rounds_others() {
        assert_eq!(fmt_num("1000"), "1000");
        assert_eq!(fmt_num("1000.0"), "1000");
        assert_eq!(fmt_num("1.23456"), "1.235");
        assert_eq!(fmt_num("frodo-16"), "frodo-16");
        assert_eq!(fmt_num("true"), "true");
    }

    #[test]
    fn latex_escape_escapes_special_characters() {
        assert_eq!(latex_escape("a_b%c&d#e$f"), "a\\_b\\%c\\&d\\#e\\$f");
        assert_eq!(latex_escape("frodo-16"), "frodo-16");
    }

    // -- Per-ID sections -----------------------------------------------------

    #[test]
    fn n0_section_renders_present_csv() {
        let csv = "bench,lwe_dim,num_records,record_bits,records_per_row,rows,cols,\
                   plaintext_bits,hint_bytes,hint_mib,db_bits,theta,l_bits,threshold_fraction,\
                   threshold_percent,c_times_cells,c_times_fraction,c_times_percent,git_commit,\
                   machine\n\
                   n0_constants,1024,1048576,8192,32,32768,32768,8,134217728,128.0,8589934592,\
                   0.984375,39,0.1794871794871795,17.948717948717948,27531845,\
                   0.02564102876931429,2.564102876931429,abc123,dev-mac\n";
        let section = section_n0(&MemorySource(&[("n0_constants", csv)]));
        assert!(section.markdown.contains("N0"));
        assert!(section.markdown.contains("128"));
        assert!(!section.markdown.contains("not run"));
    }

    #[test]
    fn n0_section_reports_not_run_when_missing() {
        let section = section_n0(&MemorySource(&[]));
        assert!(section.markdown.contains("not run"));
        assert!(section.latex.contains("not run"));
    }

    /// Builds a small, *by construction* well-formed `t1_staleness_ops.csv`
    /// (one Phase A row, one Phase B row) from named-column vectors rather
    /// than hand-counted comma placeholders, so a column added or reordered
    /// upstream cannot silently desync this test's field count from its
    /// header's.
    fn t1_staleness_fixture() -> String {
        const COMMON: &[&str] = &[
            "bench",
            "config",
            "backend",
            "num_records",
            "record_bits",
            "record_cells",
            "plaintext_bits",
            "lwe_dim",
            "rows",
            "cols",
            "records_per_row",
            "seed",
            "git_commit",
            "machine",
            "reps",
            "warmup",
            "tau",
            "k_cells",
        ];
        const PHASE_A: &[&str] = &[
            "update_kind",
            "entries_per_op",
            "apply_batch_median_ns",
            "apply_batch_mean_ns",
            "apply_batch_min_ns",
            "apply_batch_max_ns",
            "apply_batch_stddev_ns",
            "codec_bytes_per_entry",
            "fixed_width_bits_per_entry",
            "encode_median_ns",
            "encode_mean_ns",
            "encode_min_ns",
            "encode_max_ns",
            "encode_stddev_ns",
            "decode_median_ns",
            "decode_mean_ns",
            "decode_min_ns",
            "decode_max_ns",
            "decode_stddev_ns",
            "staleness_apply_median_ns",
            "staleness_apply_mean_ns",
            "staleness_apply_min_ns",
            "staleness_apply_max_ns",
            "staleness_apply_stddev_ns",
        ];
        const PHASE_B: &[&str] = &[
            "spread",
            "c",
            "rewind_full_median_ns",
            "rewind_full_mean_ns",
            "rewind_full_min_ns",
            "rewind_full_max_ns",
            "rewind_full_stddev_ns",
            "rewind_full_ns_per_cell",
            "rewind_restricted_median_ns",
            "rewind_restricted_mean_ns",
            "rewind_restricted_min_ns",
            "rewind_restricted_max_ns",
            "rewind_restricted_stddev_ns",
            "rewind_restricted_ns_per_cell",
            "restricted_ops",
            "replay_median_ns",
            "replay_mean_ns",
            "replay_min_ns",
            "replay_max_ns",
            "replay_stddev_ns",
            "patch_ns_per_cell",
            "service_patch_ns_per_cell",
            "repair_ns_per_cell_per_pair",
            "lazy_full_ns_per_cell",
            "lazy_restricted_ns_per_cell",
            "theta_time_full",
        ];
        let header: Vec<&str> = COMMON
            .iter()
            .chain(PHASE_A)
            .chain(PHASE_B)
            .copied()
            .collect();

        let common_values: &[&str] = &[
            "t1_staleness_ops",
            "simple-18",
            "simple",
            "262144",
            "8192",
            "1024",
            "8",
            "1275",
            "512",
            "512",
            "32",
            "0",
            "abc123",
            "dev-mac",
            "10",
            "2",
            "1000",
            "8",
        ];
        // Phase A: update_kind=k-cells; staleness_apply_median_ns (the
        // 20th Phase A field) = 5, this test's "maintain" value.
        let phase_a_values: &[&str] = &[
            "k-cells", "8", "100", "100", "100", "100", "0", "10", "39", "5", "5", "5", "5", "0",
            "5", "5", "5", "5", "0", "5", "5", "5", "5", "0",
        ];
        // Phase B: spread=uniform, c=100; patch=1000,
        // rewind_restricted_ns_per_cell=10 (= median 1000 / c 100, D3's
        // fixed denominator -- ratio 100), rewind_full=20 (ratio 50).
        // `restricted_ops` is deliberately 7, distinct from `c`: derive_t2
        // never reads that column (it trusts the CSV's own per-cell value),
        // but if it -- or the bench that writes it -- ever regressed to
        // dividing by `restricted_ops` instead of `c`, this row's ratio
        // would visibly change (1000/7 ≈ 142.9, not 10, giving
        // ratio_restricted ≈ 7, not 100) and the assertions below would
        // fail.
        let phase_b_values: &[&str] = &[
            "uniform", "100", "2000", "2000", "2000", "2000", "0", "20", "1000", "1000", "1000",
            "1000", "0", "10", "7", "300", "300", "300", "300", "0", "1000", "50", "2", "0.5",
            "0.4", "50",
        ];
        let phase_a_blank = vec![""; PHASE_B.len()];
        let phase_b_blank = vec![""; PHASE_A.len()];

        let phase_a_row: Vec<&str> = common_values
            .iter()
            .chain(phase_a_values)
            .chain(phase_a_blank.iter())
            .copied()
            .collect();
        let phase_b_row: Vec<&str> = common_values
            .iter()
            .chain(phase_b_blank.iter())
            .chain(phase_b_values)
            .copied()
            .collect();

        assert_eq!(
            header.len(),
            phase_a_row.len(),
            "fixture bug: Phase A row width"
        );
        assert_eq!(
            header.len(),
            phase_b_row.len(),
            "fixture bug: Phase B row width"
        );
        format!(
            "{}\n{}\n{}\n",
            header.join(","),
            phase_a_row.join(","),
            phase_b_row.join(",")
        )
    }

    #[test]
    fn t2_derives_ratios_and_q_star() {
        let csv = t1_staleness_fixture();
        let section = section_t2(&MemorySource(&[("t1_staleness_ops", &csv)]));
        assert!(
            !section.markdown.contains("error reading"),
            "{}",
            section.markdown
        );
        // patch=1000, rewind_restricted=10 -> ratio_restricted=100;
        // rewind_full=20 -> ratio_full=50.
        assert!(section.markdown.contains("| 100 |"), "{}", section.markdown);
        assert!(section.markdown.contains("| 50 |"), "{}", section.markdown);
        // maintain (staleness_apply_median_ns, k-cells, since spread=uniform)
        // = 5; Q* = (1000-5)/10 = 99.5.
        assert!(section.markdown.contains("99.5"), "{}", section.markdown);
        // n-1 = 1275-1 = 1274.
        assert!(section.markdown.contains("1274"), "{}", section.markdown);
    }

    /// T5's column list is the schema `t5_pin_policy` writes (`sim_rows`):
    /// every name in it must be a real column of that bench's header.
    #[test]
    fn t5_columns_exist_in_the_bench_schema() {
        let header: Vec<&str> = crate::sim_rows::SIM_COLUMNS
            .iter()
            .copied()
            .chain(["config", "lwe_dim", "records_per_row", "trace", "q_max"])
            .collect();
        for (name, _) in T5_COLUMNS {
            assert!(header.contains(name), "T5 column {name} is not written");
        }
        let row: Vec<String> = (0..header.len()).map(|i| format!("v{i}")).collect();
        let csv = format!("{}\n{}\n", header.join(","), row.join(","));
        let section = section_t5(&MemorySource(&[("t5_pin_policy", &csv)]));
        assert!(
            !section.markdown.contains("not run"),
            "{}",
            section.markdown
        );
        assert!(section.markdown.contains("ratio / per-cell OPT"));
    }

    #[test]
    fn t7_ops_section_renders_and_reports_not_run() {
        assert!(section_t7(&MemorySource(&[])).markdown.contains("not run"));
        let header: Vec<&str> = T7_OPS_COLUMNS.iter().map(|(n, _)| *n).collect();
        let row: Vec<String> = (0..header.len()).map(|i| format!("v{i}")).collect();
        let csv = format!("{}\n{}\n", header.join(","), row.join(","));
        let s = section_t7(&MemorySource(&[("t7_trace", &csv)]));
        assert!(s.markdown.contains("Q/day") && s.markdown.contains("v5"));
        assert!(!s.markdown.contains("error reading"));
        // The clock and archive tables are separate, each "not run" alone.
        assert!(s.markdown.contains("T7b") && s.markdown.contains("T7c"));
        assert!(s.markdown.matches("not run").count() == 2, "{}", s.markdown);
        let cols: Vec<&str> = T7_ARCHIVE_COLUMNS.iter().map(|(n, _)| *n).collect();
        let row: Vec<String> = (0..cols.len()).map(|i| format!("a{i}")).collect();
        let csv = format!("{}\n{}\n", cols.join(","), row.join(","));
        let s2 = section_t7(&MemorySource(&[("t7_archive", &csv)]));
        assert!(s2.markdown.contains("as-of, oldest (ns)") && s2.markdown.contains("a13"));
        // A short row is an inline error, not a panic.
        let bad = section_t7(&MemorySource(&[("t7_trace", "a,b\n1\n")]));
        assert!(bad.markdown.contains("error reading"));
    }

    #[test]
    fn builds_section_pivots_two_builds_side_by_side() {
        let stale = "config,backend,build,spread,c,patch_ns_per_cell,rewind_full_ns_per_cell,rewind_restricted_ns_per_cell,lazy_full_ns_per_cell\n\
            frodo-16,frodo,baseline,uniform,100,5,1,1,1\n\
            frodo-16,frodo,baseline,uniform,1000,250,2,2,2\n\
            frodo-16,frodo,v3,uniform,100,4,1,1,1\n\
            frodo-16,frodo,v3,uniform,1000,111,3,3,3\n\
            frodo-16,frodo,baseline,,,,,,\n";
        let base = "config,backend,build,answer_median_ns,answer_gbps_logical,recover_median_ns\n\
            frodo-16,frodo,baseline,900,25,70\n\
            frodo-16,frodo,v3,800,28,60\n";
        let s = section_builds(&MemorySource(&[
            ("t1_staleness_ops", stale),
            ("t1_lwe_ops", base),
        ]));
        assert!(!s.markdown.contains("error reading"), "{}", s.markdown);
        // Largest c only (1000): baseline 250 and v3 111, never the c=100 rows.
        assert!(s.markdown.contains("patch (ns/cell) [baseline]"));
        assert!(
            s.markdown.contains("| 250 |") && s.markdown.contains("| 111 |"),
            "{}",
            s.markdown
        );
        assert!(!s.markdown.contains("| 5 |"), "{}", s.markdown);
        assert!(s.markdown.contains("Answer (ns) [v3]") && s.markdown.contains("| 800 |"));
        // One build only: a pointer to the script, not a table.
        let one = section_builds(&MemorySource(&[(
            "t1_lwe_ops",
            "config,backend,answer_median_ns\nfrodo-16,frodo,900\n",
        )]));
        assert!(one.markdown.contains("only one build"), "{}", one.markdown);
        assert!(
            section_builds(&MemorySource(&[]))
                .markdown
                .contains("not run")
        );
    }

    #[test]
    fn t2_reports_not_run_when_t1_staleness_missing() {
        let section = section_t2(&MemorySource(&[]));
        assert!(section.markdown.contains("not run"));
    }

    #[test]
    fn section_reports_parse_error_without_panicking() {
        // A header with 2 columns but a 1-field data row: malformed, not
        // missing.
        let section = section_n0(&MemorySource(&[("n0_constants", "a,b\n1\n")]));
        assert!(section.markdown.contains("error reading"));
    }

    #[test]
    fn build_report_never_panics_on_an_all_missing_source() {
        let meta = RunMeta {
            git_commit: "deadbeef".to_string(),
            machine: "dev-mac".to_string(),
            build: "baseline".to_string(),
        };
        let report = build_report(&MemorySource(&[]), &meta);
        assert!(report.markdown.contains("not run"));
        assert!(
            report.markdown.matches("not run").count() >= 8,
            "every ID without a T2 CSV of its own should say not run"
        );
        assert!(report.latex.contains("not run"));
    }

    #[test]
    fn build_report_survives_one_malformed_csv_among_others() {
        let meta = RunMeta {
            git_commit: "deadbeef".to_string(),
            machine: "dev-mac".to_string(),
            build: "baseline".to_string(),
        };
        let report = build_report(&MemorySource(&[("n0_constants", "a,b\n1\n")]), &meta);
        assert!(report.markdown.contains("error reading"));
        // The other sections still rendered ("not run"), the malformed N0
        // CSV did not blank the whole report.
        assert!(report.markdown.contains("F1"));
        assert!(report.markdown.contains("not run"));
    }

    #[test]
    fn dir_csv_source_reports_missing_file_as_none() {
        let dir = std::env::temp_dir().join(format!(
            "rrpir-bench-report-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let source = DirCsvSource::new(dir.clone());
        assert_eq!(source.read("no_such_bench").unwrap(), None);
        std::fs::write(dir.join("present.csv"), "a\n1\n").unwrap();
        assert_eq!(source.read("present").unwrap(), Some("a\n1\n".to_string()));
        std::fs::remove_dir_all(&dir).ok();
    }
}
