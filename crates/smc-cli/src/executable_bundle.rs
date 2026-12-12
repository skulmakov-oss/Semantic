use crate::package_manifest::{
    admit_package_entry_module, resolve_package_import_path, PACKAGE_IMPORT_SEPARATOR,
};
use crate::source_access::SourceAccess;
use sm_front::types::{
    AstArena, ExecutableImport, Expr, ExprId, Function, Stmt, StmtId, SymbolId, TokenKind, Type,
};
use sm_front::{
    admit_logos_program_with_profile, admit_program_with_profile, lex, parse_program_with_profile,
    resolve_surface_authority, FrontendError, LogosProgram, ParserProfile, Program,
    SurfaceAuthority,
};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

pub(crate) fn executable_import_wave2_out_of_scope_message() -> &'static str {
    "top-level executable Import admits direct local-path and package-qualified helper modules plus selected local imports; alias, wildcard, and re-export forms remain out of scope"
}

/// #1933: reads and package-admits `path`'s raw source without any
/// surface classification at all - for explicit-profile commands, which
/// select RustLike or Logos directly and must never probe the other
/// grammar (Section 3 of the #1933 addendum: an explicit selection is
/// itself the authority, and consulting `resolve_surface_authority`
/// would be exactly the ownership probe explicit profiles are meant to
/// skip).
pub(crate) fn read_raw_source(path: &Path) -> Result<String, String> {
    admit_package_entry_module(path)
        .map(|_| ())
        .map_err(|e| e.to_string())?;
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("failed to resolve '{}': {}", path.display(), e))?;
    std::fs::read_to_string(&canonical)
        .map_err(|e| format!("failed to read '{}': {}", canonical.display(), e))
}

/// #1933: raw-root surface authority, frozen once and carried through
/// downstream smc-cli execution. See the #1933 addendum in
/// `docs/roadmap/stable_foundation/ssf09_diagnostic_authority_decision.md`
/// for the full frozen contract this type exists to enforce.
///
/// `RustLikeOwned(Ok(_))` is the *only* variant executable bundling
/// (`compose_executable_bundle`/`rustlike_effective_program`) may ever
/// run against - it never runs for any other variant, and the
/// classification against the raw root text is never re-derived once
/// made. A composed/bundled effective source string produced from it is
/// an internal RustLike composition artifact, not a fresh Auto
/// classification candidate - nothing in this module, or any of its
/// callers, may feed one back into `resolve_surface_authority`.
pub(crate) enum PreparedSource {
    LogosOwned(Result<LogosProgram, FrontendError>),
    RustLikeOwned(Result<Program, FrontendError>),
    Ambiguous {
        logos: Result<LogosProgram, FrontendError>,
        rustlike: Result<Program, FrontendError>,
    },
    NoSurfaceClaim,
}

#[derive(Debug)]
pub(crate) enum PrepareSourceError {
    Read(String),
    Lex {
        source: String,
        error: FrontendError,
    },
}

impl From<PrepareSourceError> for String {
    fn from(error: PrepareSourceError) -> Self {
        match error {
            PrepareSourceError::Read(message) => message,
            PrepareSourceError::Lex { error, .. } => error.to_string(),
        }
    }
}

/// #1933: the sole authority-freezing seam every smc-cli source consumer
/// must go through - classifies `path`'s raw root text exactly once via
/// the canonical `sm_front::resolve_surface_authority`, before any
/// executable bundling can occur. Returns the raw source text alongside
/// the frozen classification. A lex failure carries no admission
/// evidence for either grammar (Decision E) and remains a structured
/// preparation error so each consumer can retain its pre-#1933 diagnostic
/// rendering contract.
pub(crate) fn prepare_source(path: &Path) -> Result<(String, PreparedSource), PrepareSourceError> {
    let source = read_raw_source(path).map_err(PrepareSourceError::Read)?;
    prepare_source_text(source)
}

/// SSF-09 #1580: the same authority-freezing classification as
/// [`prepare_source`], over root text the caller already holds (an editor
/// overlay for an open document). The caller remains responsible for
/// package admission of the root path, exactly as `read_raw_source` does.
pub(crate) fn prepare_source_text(
    source: String,
) -> Result<(String, PreparedSource), PrepareSourceError> {
    let parser_profile = ParserProfile::foundation_default();
    let tokens = lex(&source).map_err(|error| PrepareSourceError::Lex {
        source: source.clone(),
        error,
    })?;
    let logos = admit_logos_program_with_profile(&source, &tokens, &parser_profile);
    let rustlike = admit_program_with_profile(&source, &tokens, &parser_profile);
    let prepared = match resolve_surface_authority(logos, rustlike) {
        SurfaceAuthority::LogosOwns(r) => PreparedSource::LogosOwned(r),
        SurfaceAuthority::RustLikeOwns(r) => PreparedSource::RustLikeOwned(r),
        SurfaceAuthority::Ambiguous { logos, rustlike } => {
            PreparedSource::Ambiguous { logos, rustlike }
        }
        SurfaceAuthority::NoSurfaceClaim => PreparedSource::NoSurfaceClaim,
    };
    Ok((source, prepared))
}

/// #1933: composes the executable bundle for a root already established
/// as `PreparedSource::RustLikeOwned(Ok(_))` by `prepare_source`. Must
/// only be called from that branch - `root_program` must be the exact
/// value `prepare_source` produced for `path`, and `raw_source` the
/// exact text it was parsed from. Performs no surface classification of
/// its own, by construction: it never calls `lex`,
/// `admit_logos_program_with_profile`, `admit_program_with_profile`, or
/// `resolve_surface_authority` against `path`'s own root text - only
/// (recursively, inside `collect_executable_bundle_plan`) RustLike
/// parsing of import targets, a RustLike composition concern, not an
/// authority decision. A composition failure here (missing helper,
/// malformed helper, cycle, unsupported import form) is unconditionally
/// terminal - never a Logos or Auto fallback.
pub(crate) fn compose_executable_bundle(
    path: &Path,
    raw_source: &str,
    root_program: &Program,
    parser_profile: &ParserProfile,
    access: &dyn SourceAccess,
) -> Result<String, String> {
    compose_executable_bundle_with_origins(path, raw_source, root_program, parser_profile, access)
        .map(BundleOrigins::into_text)
}

/// S2043 CP03: the module file one byte interval of a composed bundle
/// reproduces byte-for-byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BundleOrigin {
    /// Canonical host path of the module file.
    pub(crate) path: PathBuf,
    /// The module's diagnostic name: relative to the root module's directory.
    pub(crate) display: String,
    /// Whether this module is the checked root itself.
    pub(crate) is_root: bool,
}

/// S2043 CP03: a composed text and where its bytes came from. Only whole
/// modules composed verbatim (`ExecutableBundleMode::Full`) have an origin;
/// selected-import modules are synthesized (renamed) text, and the separators
/// between modules belong to no file. The text is held once: a module's own
/// text is the slice of its verbatim segment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct BundleOrigins {
    text: String,
    segments: Vec<(Range<usize>, Option<BundleOrigin>)>,
}

impl BundleOrigins {
    /// The composed (effective) source text.
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn into_text(self) -> String {
        self.text
    }

    /// The original module, its exact text, and the module-local byte range
    /// for `range`, when the whole range lies inside one verbatim module
    /// segment. A range touching synthesized text, a separator or two
    /// segments has no origin.
    pub(crate) fn locate(
        &self,
        range: &Range<usize>,
    ) -> Option<(&BundleOrigin, &str, Range<usize>)> {
        self.segments
            .iter()
            .find(|(span, _)| span.start <= range.start && range.end <= span.end)
            .and_then(|(span, origin)| {
                let origin = origin.as_ref()?;
                let module_text = self.text.get(span.clone())?;
                Some((
                    origin,
                    module_text,
                    range.start - span.start..range.end - span.start,
                ))
            })
    }
}

/// S2043 CP03: a module's name for diagnostic text: its path relative to the
/// root module's directory with `/` separators (`..` for modules outside it,
/// as the import itself spells them). Paths sharing no prefix with the root
/// (another drive) fall back to the file name. Never an absolute host path.
fn bundle_module_label(root: &Path, module: &Path) -> String {
    let root = crate::source_access::strip_verbatim_prefix(root);
    root.parent()
        .and_then(|dir| relative_label(dir, module, false))
        .unwrap_or_else(|| {
            crate::source_access::strip_verbatim_prefix(module)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
}

/// `module` relative to the directory `dir`, with `/` separators and `..`
/// for each level above `dir`. `None` when no such relative form exists:
/// no shared prefix (another drive), a shared Windows drive prefix without
/// its root, a non-UTF-8 component, or `module == dir`. A shared Unix
/// filesystem root alone is a relative form (`/workspace` →
/// `../tmp/outside.sm`). Never an absolute host path.
pub(crate) fn relative_path_label(dir: &Path, module: &Path) -> Option<String> {
    relative_label(dir, module, true)
}

/// [`relative_path_label`]; with `across_root == false` (the CP03 text
/// label) a module sharing only the filesystem root has no relative form.
fn relative_label(dir: &Path, module: &Path, across_root: bool) -> Option<String> {
    use std::path::Component;
    let dir = crate::source_access::strip_verbatim_prefix(dir);
    let module = crate::source_access::strip_verbatim_prefix(module);
    let dir: Vec<Component> = dir.components().collect();
    let target: Vec<Component> = module.components().collect();
    let common = dir.iter().zip(&target).take_while(|(a, b)| a == b).count();
    let drive_prefix_only = matches!(dir.first(), Some(Component::Prefix(_))) && common < 2;
    let has_root_prefix = matches!(dir.first(), Some(Component::Prefix(_) | Component::RootDir));
    let root_only = has_root_prefix && common < 2 && dir.len() > 1;
    if common == 0 || drive_prefix_only || (!across_root && root_only) {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for _ in common..dir.len() {
        parts.push("..".to_string());
    }
    for component in &target[common..] {
        parts.push(component.as_os_str().to_str()?.to_string());
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// As [`compose_executable_bundle`], also returning the origin of every
/// module segment of the composed text.
pub(crate) fn compose_executable_bundle_with_origins(
    path: &Path,
    raw_source: &str,
    root_program: &Program,
    parser_profile: &ParserProfile,
    access: &dyn SourceAccess,
) -> Result<BundleOrigins, String> {
    if root_program.imports.is_empty() {
        return Ok(BundleOrigins {
            text: raw_source.to_string(),
            segments: Vec::new(),
        });
    }
    let canonical = path.canonicalize().map_err(|e| {
        format!(
            "failed to resolve '{}': {}",
            access.display_path(path),
            access.describe_io_error(&e)
        )
    })?;
    let mut visiting = Vec::<PathBuf>::new();
    let mut planned = BTreeMap::<PathBuf, ExecutableBundleModule>::new();
    let mut order = Vec::<PathBuf>::new();
    collect_executable_bundle_plan(
        &canonical,
        ExecutableBundleMode::Full,
        parser_profile,
        &mut visiting,
        &mut planned,
        &mut order,
        access,
    )?;
    let mut bundle = String::new();
    let mut segments = Vec::new();
    for (idx, module_path) in order.into_iter().enumerate() {
        let module = planned.get(&module_path).ok_or_else(|| {
            format!(
                "missing executable bundle module '{}'",
                access.display_path(&module_path)
            )
        })?;
        let module_source = render_executable_bundle_module(module)?;
        if idx > 0 {
            bundle.push_str("\n\n");
        }
        let start = bundle.len();
        bundle.push_str(&module_source);
        // A Full-mode module is rendered as its exact source text.
        let origin = (module.mode == ExecutableBundleMode::Full).then(|| BundleOrigin {
            path: module_path.clone(),
            display: bundle_module_label(&canonical, &module_path),
            is_root: module_path == canonical,
        });
        segments.push((start..bundle.len(), origin));
        if !module_source.ends_with('\n') {
            bundle.push('\n');
        }
    }
    Ok(BundleOrigins {
        text: bundle,
        segments,
    })
}

/// #1933: given a `RustLikeOwned(Ok(program))` root, produces the
/// effective `Program` an AST-rendering or semantic-check consumer must
/// use downstream - the root's own program unchanged when there are no
/// imports (no reparse needed, since composition is then the identity),
/// or an explicit RustLike reparse of the composed bundle when there are
/// (composition changed the visible program, so the admitted root
/// `Program` no longer describes what will actually run). The reparse is
/// legitimate RustLike-domain parsing of an already-authorized internal
/// composition artifact, not a fresh Auto/Logos classification - it
/// never calls `resolve_surface_authority` and never will, by
/// construction. A reparse failure is a composition failure, not a new
/// raw-root surface outcome, and is unconditionally terminal.
pub(crate) fn rustlike_effective_program(
    path: &Path,
    raw_source: &str,
    root_program: Program,
    parser_profile: &ParserProfile,
    access: &dyn SourceAccess,
) -> Result<(String, Program), String> {
    rustlike_effective_program_with_origins(path, raw_source, root_program, parser_profile, access)
        .map(|(program, origins)| (origins.into_text(), program))
}

/// As [`rustlike_effective_program`], also returning the bundle origins
/// (empty when no bundle was composed).
pub(crate) fn rustlike_effective_program_with_origins(
    path: &Path,
    raw_source: &str,
    root_program: Program,
    parser_profile: &ParserProfile,
    access: &dyn SourceAccess,
) -> Result<(Program, BundleOrigins), String> {
    if root_program.imports.is_empty() {
        return Ok((
            root_program,
            BundleOrigins {
                text: raw_source.to_string(),
                segments: Vec::new(),
            },
        ));
    }
    let origins = compose_executable_bundle_with_origins(
        path,
        raw_source,
        &root_program,
        parser_profile,
        access,
    )?;
    let effective_program =
        parse_program_with_profile(origins.text(), parser_profile).map_err(|e| e.to_string())?;
    Ok((effective_program, origins))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct SelectedExecutableBindings {
    by_symbol: BTreeMap<String, BTreeSet<String>>,
}

impl SelectedExecutableBindings {
    fn insert(&mut self, original: String, public_name: String) {
        self.by_symbol
            .entry(original)
            .or_default()
            .insert(public_name);
    }

    fn merge_from(&mut self, other: &SelectedExecutableBindings) {
        for (original, public_names) in &other.by_symbol {
            for public_name in public_names {
                self.insert(original.clone(), public_name.clone());
            }
        }
    }

    fn selected_names(&self) -> BTreeSet<String> {
        self.by_symbol.keys().cloned().collect()
    }

    fn public_bindings(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (original, public_names) in &self.by_symbol {
            for public_name in public_names {
                out.push((original.clone(), public_name.clone()));
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ExecutableBundleMode {
    Full,
    Selected(SelectedExecutableBindings),
}

impl ExecutableBundleMode {
    fn merge(&mut self, requested: ExecutableBundleMode) {
        match requested {
            ExecutableBundleMode::Full => *self = ExecutableBundleMode::Full,
            ExecutableBundleMode::Selected(bindings) => match self {
                ExecutableBundleMode::Full => {}
                ExecutableBundleMode::Selected(existing) => existing.merge_from(&bindings),
            },
        }
    }
}

#[derive(Debug, Clone)]
struct ExecutableBundleModule {
    /// SSF-09 #1580: the module's name in diagnostic text (and the seed of
    /// its selected-import prefix), owned by the `SourceAccess` seam.
    display: String,
    source: String,
    program: sm_front::Program,
    mode: ExecutableBundleMode,
}

fn collect_executable_bundle_plan(
    path: &Path,
    requested_mode: ExecutableBundleMode,
    parser_profile: &ParserProfile,
    visiting: &mut Vec<PathBuf>,
    planned: &mut BTreeMap<PathBuf, ExecutableBundleModule>,
    order: &mut Vec<PathBuf>,
    access: &dyn SourceAccess,
) -> Result<(), String> {
    admit_package_entry_module(path)
        .map(|_| ())
        .map_err(|e| access.describe_admission_error_at(path, &e))?;
    let canonical = path.canonicalize().map_err(|e| {
        format!(
            "failed to resolve '{}': {}",
            access.display_path(path),
            access.describe_io_error(&e)
        )
    })?;
    let display = access.display_path(&canonical);
    if let Some(existing) = planned.get_mut(&canonical) {
        existing.mode.merge(requested_mode);
        return Ok(());
    }
    if let Some(pos) = visiting.iter().position(|entry| entry == &canonical) {
        let mut chain = visiting[pos..]
            .iter()
            .map(|entry| access.display_path(entry).replace('\\', "/"))
            .collect::<Vec<_>>();
        chain.push(display.replace('\\', "/"));
        return Err(format!(
            "cyclic executable helper import detected: {}",
            chain.join(" -> ")
        ));
    }
    // SSF-09 #1580: the one source-reading seam (editor overlay first in
    // the canonical check, disk otherwise).
    let source = access.read_source(&canonical)?;
    let program = parse_program_with_profile(&source, parser_profile).map_err(|e| {
        // SEP-EVO-W1-B / GAP-02: name the helper line and column (Unicode
        // scalar columns over the UTF-8 source) in the E0009 text. The
        // diagnostic itself stays unlocated (`source`/`range` null).
        let location = source
            .is_char_boundary(e.pos)
            .then(|| crate::canonical_check::line_column(&source, e.pos))
            .map(|(line, column)| format!(" (at {}:{}:{})", display, line, column))
            .unwrap_or_default();
        format!(
            "executable helper module '{}' must parse on the Rust-like source path: {}{}",
            display, e, location
        )
    })?;
    visiting.push(canonical.clone());
    for import in &program.imports {
        validate_executable_bundle_import(Path::new(&display), import)?;
        let child = resolve_package_import_path(&canonical, &import.spec)
            .map_err(|e| format!("{}: {}", display, access.describe_resolution_error(&e)))?;
        let child_mode = requested_bundle_mode_for_import(&program.arena, import);
        collect_executable_bundle_plan(
            &child,
            child_mode,
            parser_profile,
            visiting,
            planned,
            order,
            access,
        )?;
    }
    let _ = visiting.pop();
    planned.insert(
        canonical.clone(),
        ExecutableBundleModule {
            display,
            source,
            program,
            mode: requested_mode,
        },
    );
    order.push(canonical);
    Ok(())
}

fn requested_bundle_mode_for_import(
    arena: &AstArena,
    import: &ExecutableImport,
) -> ExecutableBundleMode {
    if import.select_items.is_empty() {
        return ExecutableBundleMode::Full;
    }
    let mut bindings = SelectedExecutableBindings::default();
    for item in &import.select_items {
        let original = arena.symbol_name(item.name).to_string();
        let public_name = item
            .alias
            .map(|sym| arena.symbol_name(sym).to_string())
            .unwrap_or_else(|| original.clone());
        bindings.insert(original, public_name);
    }
    ExecutableBundleMode::Selected(bindings)
}

fn validate_executable_bundle_import(
    importer: &Path,
    import: &ExecutableImport,
) -> Result<(), String> {
    if import.reexport
        || import.wildcard
        || import.alias.is_some()
        || (import.spec.contains(PACKAGE_IMPORT_SEPARATOR) && !import.select_items.is_empty())
    {
        return Err(format!(
            "{} in '{}'",
            executable_import_wave2_out_of_scope_message(),
            importer.display()
        ));
    }
    Ok(())
}

fn render_executable_bundle_module(module: &ExecutableBundleModule) -> Result<String, String> {
    match &module.mode {
        ExecutableBundleMode::Full => Ok(module.source.clone()),
        ExecutableBundleMode::Selected(bindings) => {
            synthesize_selected_executable_module(module, bindings)
        }
    }
}

fn selected_executable_import_function_only_message(importer: &Path, spec: &str) -> String {
    format!(
        "selected executable helper import '{}' in '{}' currently supports function-only helper modules; records, enums, schemas, traits, and impls remain out of scope",
        spec,
        importer.display()
    )
}

fn selected_executable_import_missing_symbol_message(
    importer: &Path,
    spec: &str,
    symbol: &str,
) -> String {
    format!(
        "selected executable helper import '{}' in '{}' is missing symbol '{}'",
        spec,
        importer.display(),
        symbol
    )
}

fn selected_executable_import_public_collision_message(
    importer: &Path,
    spec: &str,
    public_name: &str,
) -> String {
    format!(
        "selected executable helper import '{}' in '{}' binds duplicate public symbol '{}'",
        spec,
        importer.display(),
        public_name
    )
}

fn selected_executable_import_wrapper_gap_message(
    importer: &Path,
    spec: &str,
    symbol: &str,
) -> String {
    format!(
        "selected executable helper import '{}' in '{}' currently supports helper functions without defaulted parameters; '{}' stays out of scope",
        spec,
        importer.display(),
        symbol
    )
}

fn synthesize_selected_executable_module(
    module: &ExecutableBundleModule,
    bindings: &SelectedExecutableBindings,
) -> Result<String, String> {
    if !module.program.records.is_empty()
        || !module.program.adts.is_empty()
        || !module.program.schemas.is_empty()
        || !module.program.traits.is_empty()
        || !module.program.impls.is_empty()
    {
        return Err(selected_executable_import_function_only_message(
            Path::new(&module.display),
            &Path::new(&module.display)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
        ));
    }

    let function_sources = extract_top_level_function_sources(&module.source)?;
    let mut functions_by_name = BTreeMap::<String, &Function>::new();
    for func in &module.program.functions {
        let name = module.program.arena.symbol_name(func.name).to_string();
        functions_by_name.insert(name, func);
    }

    for selected in bindings.selected_names() {
        if !functions_by_name.contains_key(&selected) {
            return Err(selected_executable_import_missing_symbol_message(
                Path::new(&module.display),
                &Path::new(&module.display)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                &selected,
            ));
        }
    }

    let required = collect_required_local_functions(
        &module.program.arena,
        &functions_by_name,
        &bindings.selected_names(),
    );
    let prefix = format!("execsel_{:016x}_", fnv1a64(module.display.as_bytes()));
    let mut rename_map = BTreeMap::<String, String>::new();
    for name in &required {
        rename_map.insert(name.clone(), format!("{prefix}{name}"));
    }

    let mut public_names = BTreeSet::new();
    for (_original, public_name) in bindings.public_bindings() {
        if !public_names.insert(public_name.clone()) {
            return Err(selected_executable_import_public_collision_message(
                Path::new(&module.display),
                &Path::new(&module.display)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                &public_name,
            ));
        }
    }

    let mut pieces = Vec::<String>::new();
    for (name, source) in &function_sources {
        if !required.contains(name) {
            continue;
        }
        pieces.push(rewrite_selected_function_source(source, &rename_map)?);
    }
    for (original, public_name) in bindings.public_bindings() {
        let func = functions_by_name.get(&original).ok_or_else(|| {
            selected_executable_import_missing_symbol_message(
                Path::new(&module.display),
                &Path::new(&module.display)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                &original,
            )
        })?;
        let internal = rename_map.get(&original).ok_or_else(|| {
            format!(
                "missing internal executable selected-import binding for '{}' in '{}'",
                original, module.display
            )
        })?;
        pieces.push(render_selected_import_wrapper(
            Path::new(&module.display),
            &module.program.arena,
            func,
            &Path::new(&module.display)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            &public_name,
            internal,
        )?);
    }

    Ok(pieces.join("\n\n"))
}

fn extract_top_level_function_sources(source: &str) -> Result<Vec<(String, String)>, String> {
    let tokens = lex(source).map_err(|e| e.to_string())?;
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let mut starts = Vec::<usize>::new();
    let mut brace_depth = 0i32;
    for (idx, token) in tokens.iter().enumerate() {
        if brace_depth == 0
            && matches!(
                token.kind,
                TokenKind::KwImport
                    | TokenKind::KwFn
                    | TokenKind::KwRecord
                    | TokenKind::KwSchema
                    | TokenKind::KwEnum
                    | TokenKind::KwTrait
                    | TokenKind::KwImpl
            )
        {
            starts.push(idx);
        }
        match token.kind {
            TokenKind::LBrace => brace_depth += 1,
            TokenKind::RBrace => brace_depth -= 1,
            _ => {}
        }
    }

    let mut out = Vec::<(String, String)>::new();
    for (pos, start_idx) in starts.iter().enumerate() {
        let token = &tokens[*start_idx];
        if token.kind != TokenKind::KwFn {
            continue;
        }
        let end_pos = if let Some(next_idx) = starts.get(pos + 1) {
            tokens[*next_idx].pos
        } else {
            source.len()
        };
        let name_token = tokens
            .iter()
            .enumerate()
            .skip(*start_idx + 1)
            .find_map(|(_idx, tok)| (tok.kind == TokenKind::Ident).then_some(tok))
            .ok_or_else(|| "malformed top-level function declaration".to_string())?;
        let snippet = source[token.pos..end_pos].trim().to_string();
        out.push((name_token.text.clone(), snippet));
    }
    Ok(out)
}

fn rewrite_selected_function_source(
    source: &str,
    rename_map: &BTreeMap<String, String>,
) -> Result<String, String> {
    let tokens = lex(source).map_err(|e| e.to_string())?;
    let fn_idx = tokens
        .iter()
        .position(|tok| tok.kind == TokenKind::KwFn)
        .ok_or_else(|| "expected function token in selected helper source".to_string())?;
    let name_idx = tokens
        .iter()
        .enumerate()
        .skip(fn_idx + 1)
        .find_map(|(idx, tok)| (tok.kind == TokenKind::Ident).then_some(idx))
        .ok_or_else(|| "expected function name in selected helper source".to_string())?;

    let mut replacements = Vec::<(usize, usize, String)>::new();
    let decl = &tokens[name_idx];
    if let Some(new_name) = rename_map.get(&decl.text) {
        replacements.push((decl.pos, decl.pos + decl.text.len(), new_name.clone()));
    }

    for idx in 0..tokens.len() {
        let token = &tokens[idx];
        if token.kind != TokenKind::Ident || idx == name_idx {
            continue;
        }
        let Some(new_name) = rename_map.get(&token.text) else {
            continue;
        };
        let next_kind = tokens.get(idx + 1).map(|tok| tok.kind);
        let prev_kind = idx
            .checked_sub(1)
            .and_then(|pos| tokens.get(pos))
            .map(|tok| tok.kind);
        if next_kind == Some(TokenKind::LParen) && prev_kind != Some(TokenKind::Dot) {
            replacements.push((token.pos, token.pos + token.text.len(), new_name.clone()));
        }
    }

    replacements.sort_by_key(|replacement| core::cmp::Reverse(replacement.0));
    let mut out = source.to_string();
    for (start, end, replacement) in replacements {
        out.replace_range(start..end, &replacement);
    }
    Ok(out)
}

fn render_selected_import_wrapper(
    importer: &Path,
    arena: &AstArena,
    func: &Function,
    spec: &str,
    public_name: &str,
    internal_name: &str,
) -> Result<String, String> {
    if func.param_defaults.iter().any(|default| default.is_some()) {
        return Err(selected_executable_import_wrapper_gap_message(
            importer,
            spec,
            arena.symbol_name(func.name),
        ));
    }
    let type_params = render_type_params_with_bounds(arena, &func.type_params, &func.trait_bounds);
    let params = func
        .params
        .iter()
        .map(|(name, ty)| format!("{}: {}", arena.symbol_name(*name), render_type(arena, ty)))
        .collect::<Vec<_>>()
        .join(", ");
    let args = func
        .params
        .iter()
        .map(|(name, _)| arena.symbol_name(*name).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    if func.ret == Type::Unit {
        Ok(format!(
            "fn {public_name}{type_params}({params}) {{\n    {internal_name}({args});\n    return;\n}}"
        ))
    } else {
        Ok(format!(
            "fn {public_name}{type_params}({params}) -> {} {{\n    return {internal_name}({args});\n}}",
            render_type(arena, &func.ret)
        ))
    }
}

fn render_type_params_with_bounds(
    arena: &AstArena,
    type_params: &[SymbolId],
    trait_bounds: &[sm_front::types::TraitBound],
) -> String {
    if type_params.is_empty() {
        return String::new();
    }
    let mut rendered = Vec::<String>::new();
    for param in type_params {
        let mut item = arena.symbol_name(*param).to_string();
        let bounds = trait_bounds
            .iter()
            .filter(|bound| bound.param == *param)
            .map(|bound| arena.symbol_name(bound.bound).to_string())
            .collect::<Vec<_>>();
        if !bounds.is_empty() {
            item.push_str(": ");
            item.push_str(&bounds.join(" + "));
        }
        rendered.push(item);
    }
    format!("<{}>", rendered.join(", "))
}

fn render_type(arena: &AstArena, ty: &Type) -> String {
    match ty {
        Type::Quad => "quad".to_string(),
        Type::QVec(width) => format!("qvec{}", width),
        Type::Bool => "bool".to_string(),
        Type::Text => "text".to_string(),
        Type::Bytes => "Bytes".to_string(),
        Type::Sequence(sequence) => format!("Sequence({})", render_type(arena, &sequence.item)),
        Type::Map(map) => format!(
            "Map({}, {})",
            render_type(arena, &map.key),
            render_type(arena, &map.val)
        ),
        Type::Closure(closure) => format!(
            "Closure({} -> {})",
            render_type(arena, &closure.param),
            render_type(arena, &closure.ret)
        ),
        Type::I32 => "i32".to_string(),
        Type::U32 => "u32".to_string(),
        Type::Fx => "fx".to_string(),
        Type::F64 => "f64".to_string(),
        Type::Measured(base, unit) => {
            format!("{}[{}]", render_type(arena, base), arena.symbol_name(*unit))
        }
        Type::RangeI32 => "RangeI32".to_string(),
        Type::Tuple(items) => format!(
            "({})",
            items
                .iter()
                .map(|item| render_type(arena, item))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Type::Option(inner) => format!("Option({})", render_type(arena, inner)),
        Type::Result(ok, err) => format!(
            "Result({}, {})",
            render_type(arena, ok),
            render_type(arena, err)
        ),
        Type::Record(name) | Type::Adt(name) | Type::TypeVar(name) => {
            arena.symbol_name(*name).to_string()
        }
        Type::Unit => "()".to_string(),
    }
}

fn collect_required_local_functions(
    arena: &AstArena,
    functions_by_name: &BTreeMap<String, &Function>,
    selected: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut required = BTreeSet::<String>::new();
    let mut queue: Vec<String> = selected.iter().cloned().collect();
    while let Some(name) = queue.pop() {
        if !required.insert(name.clone()) {
            continue;
        }
        let Some(func) = functions_by_name.get(&name) else {
            continue;
        };
        let mut deps = BTreeSet::<String>::new();
        collect_local_calls_from_function(arena, func, functions_by_name, &mut deps);
        for dep in deps {
            if !required.contains(&dep) {
                queue.push(dep);
            }
        }
    }
    required
}

fn collect_local_calls_from_function(
    arena: &AstArena,
    func: &Function,
    functions_by_name: &BTreeMap<String, &Function>,
    out: &mut BTreeSet<String>,
) {
    for expr in func.param_defaults.iter().flatten() {
        collect_local_calls_from_expr(arena, *expr, functions_by_name, out);
    }
    for expr in &func.requires {
        collect_local_calls_from_expr(arena, *expr, functions_by_name, out);
    }
    for expr in &func.ensures {
        collect_local_calls_from_expr(arena, *expr, functions_by_name, out);
    }
    for expr in &func.invariants {
        collect_local_calls_from_expr(arena, *expr, functions_by_name, out);
    }
    for stmt in &func.body {
        collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
    }
}

fn collect_local_calls_from_stmt(
    arena: &AstArena,
    stmt_id: StmtId,
    functions_by_name: &BTreeMap<String, &Function>,
    out: &mut BTreeSet<String>,
) {
    match arena.stmt(stmt_id) {
        Stmt::Const { value, .. }
        | Stmt::Let { value, .. }
        | Stmt::Discard { value, .. }
        | Stmt::Assign { value, .. }
        | Stmt::AssignTuple { value, .. } => {
            collect_local_calls_from_expr(arena, *value, functions_by_name, out)
        }
        Stmt::Break(Some(value)) => {
            collect_local_calls_from_expr(arena, *value, functions_by_name, out)
        }
        Stmt::Break(None) | Stmt::Continue => {}
        Stmt::LetTuple { value, .. } | Stmt::LetRecord { value, .. } => {
            collect_local_calls_from_expr(arena, *value, functions_by_name, out);
        }
        Stmt::LetElseRecord {
            value, else_return, ..
        }
        | Stmt::LetElseTuple {
            value, else_return, ..
        } => {
            collect_local_calls_from_expr(arena, *value, functions_by_name, out);
            if let Some(expr) = else_return {
                collect_local_calls_from_expr(arena, *expr, functions_by_name, out);
            }
        }
        Stmt::ForEach { iterable, body, .. } => {
            collect_local_calls_from_expr(arena, *iterable, functions_by_name, out);
            for stmt in body {
                collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
            }
        }
        Stmt::ForRange { range, body, .. } => {
            collect_local_calls_from_expr(arena, *range, functions_by_name, out);
            for stmt in body {
                collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
            }
        }
        Stmt::While { condition, body } => {
            collect_local_calls_from_expr(arena, *condition, functions_by_name, out);
            for stmt in body {
                collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
            }
        }
        Stmt::Loop { body } => {
            for stmt in body {
                collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
            }
        }
        Stmt::Guard {
            condition,
            else_return,
        } => {
            collect_local_calls_from_expr(arena, *condition, functions_by_name, out);
            if let Some(expr) = else_return {
                collect_local_calls_from_expr(arena, *expr, functions_by_name, out);
            }
        }
        Stmt::If {
            condition,
            then_block,
            else_block,
        } => {
            collect_local_calls_from_expr(arena, *condition, functions_by_name, out);
            for stmt in then_block {
                collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
            }
            for stmt in else_block {
                collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
            }
        }
        Stmt::Match {
            scrutinee,
            arms,
            default,
        } => {
            collect_local_calls_from_expr(arena, *scrutinee, functions_by_name, out);
            for arm in arms {
                if let Some(guard) = arm.guard {
                    collect_local_calls_from_expr(arena, guard, functions_by_name, out);
                }
                for stmt in &arm.block {
                    collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
                }
            }
            for stmt in default.iter().flatten() {
                collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
            }
        }
        Stmt::Return(expr) => {
            if let Some(expr) = expr {
                collect_local_calls_from_expr(arena, *expr, functions_by_name, out);
            }
        }
        Stmt::Expr(expr) => collect_local_calls_from_expr(arena, *expr, functions_by_name, out),
    }
}

fn collect_local_calls_from_expr(
    arena: &AstArena,
    expr_id: ExprId,
    functions_by_name: &BTreeMap<String, &Function>,
    out: &mut BTreeSet<String>,
) {
    match arena.expr(expr_id) {
        Expr::SequenceLiteral(sequence) => {
            for item in &sequence.items {
                collect_local_calls_from_expr(arena, *item, functions_by_name, out);
            }
        }
        Expr::Tuple(items) => {
            for item in items {
                collect_local_calls_from_expr(arena, *item, functions_by_name, out);
            }
        }
        Expr::RecordLiteral(record) => {
            for field in &record.fields {
                collect_local_calls_from_expr(arena, field.value, functions_by_name, out);
            }
        }
        Expr::RecordField(record) => {
            collect_local_calls_from_expr(arena, record.base, functions_by_name, out);
        }
        Expr::SequenceIndex(index) => {
            collect_local_calls_from_expr(arena, index.base, functions_by_name, out);
            collect_local_calls_from_expr(arena, index.index, functions_by_name, out);
        }
        Expr::Closure(closure) => {
            collect_local_calls_from_expr(arena, closure.body, functions_by_name, out);
        }
        Expr::RecordUpdate(update) => {
            collect_local_calls_from_expr(arena, update.base, functions_by_name, out);
            for field in &update.fields {
                collect_local_calls_from_expr(arena, field.value, functions_by_name, out);
            }
        }
        Expr::AdtCtor(ctor) => {
            for payload in &ctor.payload {
                collect_local_calls_from_expr(arena, *payload, functions_by_name, out);
            }
        }
        Expr::Call(callee, args) => {
            let callee_name = arena.symbol_name(*callee).to_string();
            if functions_by_name.contains_key(&callee_name) {
                out.insert(callee_name);
            }
            for arg in args {
                collect_local_calls_from_expr(arena, arg.value, functions_by_name, out);
            }
        }
        Expr::Unary(_, inner) => {
            collect_local_calls_from_expr(arena, *inner, functions_by_name, out)
        }
        Expr::Binary(left, _, right) => {
            collect_local_calls_from_expr(arena, *left, functions_by_name, out);
            collect_local_calls_from_expr(arena, *right, functions_by_name, out);
        }
        Expr::Range(range) => {
            collect_local_calls_from_expr(arena, range.start, functions_by_name, out);
            collect_local_calls_from_expr(arena, range.end, functions_by_name, out);
        }
        Expr::Block(block) => {
            for stmt in &block.statements {
                collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
            }
            collect_local_calls_from_expr(arena, block.tail, functions_by_name, out);
        }
        Expr::If(expr) => {
            collect_local_calls_from_expr(arena, expr.condition, functions_by_name, out);
            collect_local_calls_from_block(arena, &expr.then_block, functions_by_name, out);
            collect_local_calls_from_block(arena, &expr.else_block, functions_by_name, out);
        }
        Expr::IfLet(expr) => {
            collect_local_calls_from_expr(arena, expr.value, functions_by_name, out);
            collect_local_calls_from_block(arena, &expr.then_block, functions_by_name, out);
            collect_local_calls_from_block(arena, &expr.else_block, functions_by_name, out);
        }
        Expr::Match(expr) => {
            collect_local_calls_from_expr(arena, expr.scrutinee, functions_by_name, out);
            for arm in &expr.arms {
                if let Some(guard) = arm.guard {
                    collect_local_calls_from_expr(arena, guard, functions_by_name, out);
                }
                collect_local_calls_from_block(arena, &arm.block, functions_by_name, out);
            }
            if let Some(default) = &expr.default {
                collect_local_calls_from_block(arena, default, functions_by_name, out);
            }
        }
        Expr::Loop(loop_expr) => {
            for stmt in &loop_expr.body {
                collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
            }
        }
        Expr::QuadLiteral(_)
        | Expr::BoolLiteral(_)
        | Expr::TextLiteral(_)
        | Expr::NumericLiteral(_)
        | Expr::Var(_) => {}
    }
}

fn collect_local_calls_from_block(
    arena: &AstArena,
    block: &sm_front::types::BlockExpr,
    functions_by_name: &BTreeMap<String, &Function>,
    out: &mut BTreeSet<String>,
) {
    for stmt in &block.statements {
        collect_local_calls_from_stmt(arena, *stmt, functions_by_name, out);
    }
    collect_local_calls_from_expr(arena, block.tail, functions_by_name, out);
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::{bundle_module_label, relative_path_label};
    use std::path::Path;

    #[test]
    fn relative_path_label_is_relative_or_none() {
        let dir = Path::new("/w/fixture/app");
        assert_eq!(
            relative_path_label(dir, Path::new("/w/fixture/outside.sm")).as_deref(),
            Some("../outside.sm")
        );
        assert_eq!(
            relative_path_label(dir, Path::new("/w/fixture/app/sub/h.sm")).as_deref(),
            Some("sub/h.sm")
        );
        // Only the filesystem root in common is still a relative form
        // (Codex review on #2055): `/workspace` → `/tmp/outside.sm`.
        assert_eq!(
            relative_path_label(dir, Path::new("/other/h.sm")).as_deref(),
            Some("../../../other/h.sm")
        );
        assert_eq!(
            relative_path_label(Path::new("/workspace"), Path::new("/tmp/outside.sm")).as_deref(),
            Some("../tmp/outside.sm")
        );
        assert_eq!(relative_path_label(dir, dir), None);
    }

    /// Another drive, or a shared drive prefix without its root, has no
    /// relative form; a shared drive root does.
    #[cfg(windows)]
    #[test]
    fn relative_path_label_needs_the_same_windows_drive_root() {
        assert_eq!(
            relative_path_label(Path::new(r"C:\w\app"), Path::new(r"D:\h.sm")),
            None
        );
        assert_eq!(
            relative_path_label(Path::new(r"C:\w\app"), Path::new(r"C:h.sm")),
            None
        );
        assert_eq!(
            relative_path_label(Path::new(r"C:\w\app"), Path::new(r"C:\t\h.sm")).as_deref(),
            Some("../../t/h.sm")
        );
    }

    /// The legacy text label keeps its CP03 rule: a module sharing only the
    /// filesystem root with the root module's directory is named by file name.
    #[test]
    fn bundle_module_label_keeps_file_name_when_only_the_root_is_shared() {
        assert_eq!(
            bundle_module_label(
                Path::new("/w/fixture/app/main.sm"),
                Path::new("/other/h.sm")
            ),
            "h.sm"
        );
        assert_eq!(
            bundle_module_label(
                Path::new("/w/fixture/app/main.sm"),
                Path::new("/w/fixture/o.sm")
            ),
            "../o.sm"
        );
    }
}
