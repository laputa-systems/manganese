use std::collections::BTreeMap;

#[derive(Debug)]
pub enum Declaration {
    Present(String),
    None { reason: String },
}

#[derive(Debug)]
pub enum Comparator {
    Exact { surface: String },
    Tolerance { bound: f64, surface: String },
}

/// How a box's harness is tied to the frozen archive through a public surface.
#[derive(Debug)]
pub enum Anchor {
    /// `make <target>` runs the frozen-browser comparison.
    Check { target: String, description: String },
    /// The comparison applies but has not been established yet.
    Pending { reason: String },
    /// No frozen-browser surface exists, as for a synthetic reference.
    None { reason: String },
}

#[derive(Debug)]
pub enum Fuzz { Bytes { max_len: usize }, Corpus { seeds: Vec<String>, max_len: usize }, Driver { program: String } }

#[derive(Debug)]
pub struct Spec {
    pub(crate) seam: String,
    pub(crate) streaming: Declaration,
    pub(crate) reentrancy: Declaration,
    pub(crate) callbacks: Declaration,
    pub(crate) threading: Declaration,
    pub(crate) wire: u32,
    pub(crate) corpus: String,
    pub(crate) environment: Declaration,
    pub(crate) comparator: Comparator,
    pub(crate) varying: Declaration,
    pub(crate) ordering: Declaration,
    pub(crate) defects: Declaration,
    pub(crate) improvements: Declaration,
    pub(crate) anchor: Anchor,
    pub(crate) holdout_percent: u8,
    pub(crate) oracle: String,
    pub(crate) candidate: String,
    pub(crate) fuzz: Fuzz,
    pub(crate) acceptance_cases: u64,
}

fn nonempty(value: &str, key: &str) -> Result<String, String> {
    if value.trim().is_empty() { return Err(format!("{key} must not be empty")); }
    Ok(value.to_owned())
}

fn declaration(value: &str, key: &str) -> Result<Declaration, String> {
    if let Some(reason) = value.strip_prefix("none: ") {
        Ok(Declaration::None { reason: nonempty(reason, key)? })
    } else if value == "none" || value.starts_with("none:") {
        Err(format!("{key}: none requires a reason"))
    } else {
        Ok(Declaration::Present(nonempty(value, key)?))
    }
}

fn anchor(value: &str) -> Result<Anchor, String> {
    if let Some(command) = value.strip_prefix("make ") {
        let (target, description) = command.split_once(' ').ok_or("anchor: make requires a target and a description")?;
        if target.is_empty() || !target.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
            return Err("anchor: invalid make target".into());
        }
        return Ok(Anchor::Check { target: target.to_owned(), description: nonempty(description, "anchor")? });
    }
    if let Some(reason) = value.strip_prefix("pending: ") { return Ok(Anchor::Pending { reason: nonempty(reason, "anchor")? }); }
    if let Some(reason) = value.strip_prefix("none: ") { return Ok(Anchor::None { reason: nonempty(reason, "anchor")? }); }
    Err("anchor must be `make <target> <description>`, `pending: <reason>` or `none: <reason>`".into())
}

enum RawValue { String(String), Integer(String) }

/// Specs accepted before requirements manifest version 2 declare an arm64 evidence path. Their
/// receipts bind the spec bytes, so the key stays readable; arm64 is outside the campaign and the
/// value is ignored.
const LEGACY_ARM64_EVIDENCE: &str = "arm64_evidence";

impl Spec {
    pub fn seam(&self) -> &str { &self.seam }
    pub fn streaming(&self) -> &Declaration { &self.streaming }
    pub fn reentrancy(&self) -> &Declaration { &self.reentrancy }
    pub fn callbacks(&self) -> &Declaration { &self.callbacks }
    pub fn threading(&self) -> &Declaration { &self.threading }
    pub fn wire_version(&self) -> u32 { self.wire }
    pub fn corpus_sources(&self) -> &str { &self.corpus }
    pub fn environment(&self) -> &Declaration { &self.environment }
    pub fn comparator(&self) -> &Comparator { &self.comparator }
    pub fn varying_relationships(&self) -> &Declaration { &self.varying }
    pub fn ordering(&self) -> &Declaration { &self.ordering }
    pub fn oracle_defects(&self) -> &Declaration { &self.defects }
    pub fn improvements(&self) -> &Declaration { &self.improvements }
    pub fn anchor(&self) -> &Anchor { &self.anchor }

    /// The facts `scripts/accept` needs, one `key value` line each.
    pub fn acceptance_facts(&self) -> String {
        let anchor = match &self.anchor {
            Anchor::Check { target, .. } => format!("check {target}"),
            Anchor::Pending { reason } => format!("pending {reason}"),
            Anchor::None { reason } => format!("none {reason}"),
        };
        format!("oracle {}\ncandidate {}\nacceptance_cases {}\nanchor {anchor}\n", self.oracle, self.candidate, self.acceptance_cases)
    }
    pub fn holdout_percent(&self) -> u8 { self.holdout_percent }
    pub fn oracle(&self) -> &str { &self.oracle }
    pub fn candidate(&self) -> &str { &self.candidate }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut values = BTreeMap::new();
        for (line, raw) in text.lines().enumerate() {
            let raw = raw.trim();
            if raw.is_empty() || raw.starts_with('#') { continue; }
            let (key, value) = raw.split_once('=').ok_or_else(|| format!("line {}: expected key = value", line + 1))?;
            let key = key.trim();
            let value = value.trim();
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
                return Err(format!("line {}: invalid key", line + 1));
            }
            let value = if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
                let s = &value[1..value.len()-1];
                if s.contains(['"', '\\']) { return Err(format!("line {}: escapes are not supported", line + 1)); }
                RawValue::String(s.to_owned())
            } else if value.bytes().all(|b| b.is_ascii_digit()) && !value.is_empty() {
                if value.len() > 1 && value.starts_with('0') { return Err(format!("line {}: integer has a leading zero", line + 1)); }
                RawValue::Integer(value.to_owned())
            } else { return Err(format!("line {}: expected a basic string or integer", line + 1)); };
            if values.insert(key.to_owned(), value).is_some() { return Err(format!("duplicate {key}")); }
        }
        fn take(values: &mut BTreeMap<String, RawValue>, key: &str) -> Result<String, String> {
            let value = values.remove(key).ok_or_else(|| format!("missing {key}"))?;
            match value { RawValue::String(value) => nonempty(&value, key), RawValue::Integer(_) => Err(format!("{key} must be a string")) }
        }
        fn integer(values: &mut BTreeMap<String, RawValue>, key: &str) -> Result<String, String> {
            match values.remove(key).ok_or_else(|| format!("missing {key}"))? {
                RawValue::Integer(value) => Ok(value), RawValue::String(_) => Err(format!("{key} must be an integer")),
            }
        }
        let seam = take(&mut values, "seam")?;
        let streaming = declaration(&take(&mut values, "streaming")?, "streaming")?;
        let reentrancy = declaration(&take(&mut values, "reentrancy")?, "reentrancy")?;
        let callbacks = declaration(&take(&mut values, "callbacks")?, "callbacks")?;
        let threading = declaration(&take(&mut values, "threading")?, "threading")?;
        let wire = integer(&mut values, "wire_version")?.parse::<u32>().map_err(|_| "invalid wire_version")?;
        if wire != 1 { return Err("unsupported wire_version".into()); }
        let corpus = take(&mut values, "corpus_sources")?;
        let environment = declaration(&take(&mut values, "environment")?, "environment")?;
        let comparison = take(&mut values, "comparison")?;
        let surface = take(&mut values, "observable_surface")?;
        let comparator = match comparison.as_str() {
            "exact" => Comparator::Exact { surface },
            "tolerance" => {
                let bound = take(&mut values, "tolerance_bound")?.parse::<f64>().map_err(|_| "invalid tolerance_bound")?;
                if !bound.is_finite() || bound < 0.0 { return Err("invalid tolerance_bound".into()); }
                Comparator::Tolerance { bound, surface }
            }
            _ => return Err("invalid comparison".into()),
        };
        let varying = declaration(&take(&mut values, "varying_relationships")?, "varying_relationships")?;
        if let Declaration::Present(s) = &varying {
            let check = s.split_once("check: ").map(|(_, value)| value.trim()).unwrap_or("");
            if check.is_empty() { return Err("varying_relationships requires a relationship check".into()); }
        }
        let ordering = declaration(&take(&mut values, "ordering")?, "ordering")?;
        let defects = declaration(&take(&mut values, "oracle_defects")?, "oracle_defects")?;
        let improvements = declaration(&take(&mut values, "improvements")?, "improvements")?;
        for (key, item) in [("oracle_defects", &defects), ("improvements", &improvements)] {
            if let Declaration::Present(s) = item {
                let assertion = s.split_once("assert: ").map(|(_, value)| value.trim()).unwrap_or("");
                if assertion.is_empty() { return Err(format!("{key} requires an absolute assertion")); }
            }
        }
        let anchor = anchor(&take(&mut values, "anchor")?)?;
        if values.contains_key(LEGACY_ARM64_EVIDENCE) { take(&mut values, LEGACY_ARM64_EVIDENCE)?; }
        let holdout_percent = integer(&mut values, "holdout_percent")?.parse::<u8>().map_err(|_| "invalid holdout_percent")?;
        if !(30..=99).contains(&holdout_percent) { return Err("holdout_percent must be 30..99".into()); }
        let oracle = take(&mut values, "oracle")?;
        let candidate = take(&mut values, "candidate")?;
        let fuzz_kind = take(&mut values, "fuzz")?;
        let mut max_len = || -> Result<usize, String> {
            let max_len = integer(&mut values, "fuzz_max_len")?.parse::<usize>().map_err(|_| "invalid fuzz_max_len")?;
            if max_len == 0 || max_len > 1_048_576 { return Err("fuzz_max_len must be 1..1048576".into()); }
            Ok(max_len)
        };
        let fuzz = match fuzz_kind.as_str() {
            "bytes" => Fuzz::Bytes { max_len: max_len()? },
            "corpus" => {
                let max_len = max_len()?;
                let seeds = take(&mut values, "fuzz_seeds")?.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
                if seeds.is_empty() || seeds.iter().any(|s| !super::name(s)) { return Err("invalid fuzz_seeds".into()); }
                Fuzz::Corpus { seeds, max_len }
            }
            "driver" => Fuzz::Driver { program: take(&mut values, "fuzz_driver")? },
            _ => return Err("invalid fuzz generator".into()),
        };
        let acceptance_cases = integer(&mut values, "acceptance_cases")?.parse::<u64>().map_err(|_| "invalid acceptance_cases")?;
        if acceptance_cases == 0 { return Err("acceptance_cases must be positive".into()); }
        if !values.is_empty() { return Err(format!("unknown keys: {:?}", values.keys())); }
        Ok(Self { seam, streaming, reentrancy, callbacks, threading, wire, corpus, environment, comparator, varying, ordering, defects, improvements, anchor, holdout_percent, oracle, candidate, fuzz, acceptance_cases })
    }
}

#[cfg(test)]
mod tests {
    use super::Spec;

    const SPEC: &str = r#"
seam = "legacy spec"
streaming = "none: synthetic"
reentrancy = "none: synthetic"
callbacks = "none: synthetic"
threading = "none: synthetic"
wire_version = 1
corpus_sources = "none: synthetic"
environment = "none: synthetic"
comparison = "exact"
observable_surface = "synthetic"
varying_relationships = "none: synthetic"
ordering = "none: synthetic"
oracle_defects = "none: synthetic"
improvements = "none: synthetic"
anchor = "none: synthetic"
holdout_percent = 30
oracle = "/usr/bin/true"
candidate = "/usr/bin/true"
fuzz = "bytes"
fuzz_max_len = 1
acceptance_cases = 1
"#;

    #[test]
    fn a_spec_needs_no_arm64_evidence() {
        let facts = Spec::parse(SPEC).unwrap().acceptance_facts();
        assert_eq!(facts, "oracle /usr/bin/true\ncandidate /usr/bin/true\nacceptance_cases 1\nanchor none synthetic\n");
    }

    #[test]
    fn a_legacy_arm64_evidence_key_is_accepted_and_ignored() {
        let plain = Spec::parse(SPEC).unwrap().acceptance_facts();
        for value in ["harness: run the synthetic protocol harness natively on arm64", "captures: none produced", "not a recognized path"] {
            let legacy = SPEC.replace("anchor = \"none: synthetic\"\n", &format!("anchor = \"none: synthetic\"\narm64_evidence = \"{value}\"\n"));
            assert!(legacy.contains("arm64_evidence"));
            let spec = Spec::parse(&legacy).unwrap_or_else(|e| panic!("{value}: {e}"));
            assert_eq!(spec.acceptance_facts(), plain, "{value}");
            assert!(!spec.acceptance_facts().contains("arm64"), "{value}");
        }
    }

    #[test]
    fn a_legacy_arm64_evidence_key_keeps_the_value_rules() {
        for line in ["arm64_evidence = 1", "arm64_evidence = \"\"", "arm64_evidence = \" \""] {
            let legacy = format!("{SPEC}{line}\n");
            assert!(Spec::parse(&legacy).is_err(), "{line}");
        }
        let duplicate = format!("{SPEC}arm64_evidence = \"harness: a\"\narm64_evidence = \"harness: b\"\n");
        assert!(Spec::parse(&duplicate).unwrap_err().contains("duplicate arm64_evidence"));
    }
}
