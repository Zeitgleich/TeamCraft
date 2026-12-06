//! `Options::internal_exports` (TeamCraft): an exported function that nothing outside the module
//! calls does not root what it reaches in the main module.
//!
//! The input mirrors a C library linked into a Rust binary: rustc exports the library's
//! `#[no_mangle] extern "C"` hook (`hook`), which reaches the library (`library`), and only a
//! split module calls the hook. Rooted as an export, the hook kept the whole library in the main
//! module; as an internal export it goes with its only caller into the split module, and the main
//! module no longer exports it.
//!
//! The calls have no `reloc.CODE` entries; the splitter takes pure call-forwarding bodies as
//! stubs and follows their calls (see `no_reloc_stub_end_to_end.rs`), which is all this needs.

use std::borrow::Cow;

use wasm_encoder::{
    CodeSection, CustomSection, ExportKind, ExportSection, Function, FunctionSection,
    ImportSection, Instruction, LinkingSection, MemorySection, MemoryType, Module, RefType,
    SymbolTable, TableSection, TableType, TypeSection,
};
use wasmparser::{Parser, Payload};

use wasm_split_cli_support::{transform, CostModel, Options};

#[path = "../src/magic_constants.rs"]
mod magic_constants;

const SPLIT_NAME: &str = "store";
const SPLIT_HASH: &str = "00000000000000000000000000000000";
/// Input layout: 0 = the split's placeholder import, then the defined functions.
const LIBRARY_IDX: u32 = 1;
const HOOK_IDX: u32 = 2;
const SPLIT_BODY_IDX: u32 = 3;
const MAIN_IDX: u32 = 4;
const HOOK_EXPORT: &str = "library_os_init";

#[test]
fn internal_export_goes_with_its_split_caller() {
    let output = split(&[HOOK_EXPORT]);
    assert!(
        !output.main_exports.iter().any(|name| name == HOOK_EXPORT),
        "an internal export that moved out of main must not stay exported: {:?}",
        output.main_exports
    );
    // Main keeps only `main`; the split gets its entry, the hook and the library.
    assert_eq!(output.main_defined, 1, "main should define only `main`");
    assert_eq!(
        output.split_defined, 3,
        "the split should define entry, hook and library"
    );
}

#[test]
fn prefix_pattern_names_internal_exports() {
    let output = split(&["library_*"]);
    assert_eq!(output.main_defined, 1);
    assert_eq!(output.split_defined, 3);
}

#[test]
fn exports_are_main_roots_by_default() {
    let output = split(&[]);
    assert!(output.main_exports.iter().any(|name| name == HOOK_EXPORT));
    assert_eq!(
        output.main_defined, 3,
        "main keeps the hook and the library it reaches"
    );
    // Its entry, and the shim that calls the hook in main through the function table.
    assert_eq!(output.split_defined, 2, "the split keeps only its entry");
}

#[test]
fn internal_export_called_from_main_stays_exported_from_main() {
    let input = build_input_wasm(true);
    let output = run(&input, &[HOOK_EXPORT]);
    assert!(output.main_exports.iter().any(|name| name == HOOK_EXPORT));
    assert_eq!(output.main_defined, 3);
}

#[test]
fn function_also_exported_under_another_name_stays_in_main() {
    let input = build_input_wasm_with(false, Some("library_alias_for_js"));
    let output = run(&input, &[HOOK_EXPORT]);
    assert!(output.main_exports.iter().any(|name| name == HOOK_EXPORT));
    assert_eq!(output.main_defined, 3);
}

struct Output {
    main_exports: Vec<String>,
    main_defined: usize,
    split_defined: usize,
}

fn split(internal_exports: &[&str]) -> Output {
    run(&build_input_wasm(false), internal_exports)
}

fn run(input: &[u8], internal_exports: &[&str]) -> Output {
    let tmp = tempfile::tempdir().expect("create tmpdir");
    let main_out = tmp.path().join("main.wasm");
    let mut opts = Options::new(input);
    opts.output_dir = tmp.path();
    opts.main_out_path = &main_out;
    opts.cost_model = Some(CostModel::DisableMerging);
    opts.internal_exports = internal_exports;
    transform(opts).expect("transform succeeds");

    let main = std::fs::read(&main_out).expect("read main.wasm");
    let split =
        std::fs::read(tmp.path().join(format!("split_{SPLIT_NAME}.wasm"))).expect("read split");
    Output {
        main_exports: export_names(&main),
        main_defined: defined_functions(&main),
        split_defined: defined_functions(&split),
    }
}

/// The library: `hook` forwards to `library`; only the split's entry calls `hook`. With
/// `main_calls_hook`, `main` calls it too.
fn build_input_wasm(main_calls_hook: bool) -> Vec<u8> {
    build_input_wasm_with(main_calls_hook, None)
}

/// As [`build_input_wasm`], with the hook also exported as `maybe_alias`.
fn build_input_wasm_with(main_calls_hook: bool, maybe_alias: Option<&str>) -> Vec<u8> {
    let mut module = Module::new();

    let mut types = TypeSection::new();
    types.ty().function([], []);
    module.section(&types);

    let mut imports = ImportSection::new();
    imports.import(
        magic_constants::PLACEHOLDER_IMPORT_MODULE,
        &format!("__wasm_split_00{SPLIT_NAME}00_import_{SPLIT_HASH}"),
        wasm_encoder::EntityType::Function(0),
    );
    module.section(&imports);

    let mut functions = FunctionSection::new();
    for _ in LIBRARY_IDX..=MAIN_IDX {
        functions.function(0);
    }
    module.section(&functions);

    let mut tables = TableSection::new();
    tables.table(TableType {
        element_type: RefType::FUNCREF,
        minimum: 1,
        maximum: Some(1),
        table64: false,
        shared: false,
    });
    module.section(&tables);

    let mut memories = MemorySection::new();
    memories.memory(MemoryType {
        minimum: 1,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    module.section(&memories);

    let mut exports = ExportSection::new();
    exports.export(
        &format!("__wasm_split_00{SPLIT_NAME}00_export_{SPLIT_HASH}"),
        ExportKind::Func,
        SPLIT_BODY_IDX,
    );
    exports.export("main", ExportKind::Func, MAIN_IDX);
    exports.export(HOOK_EXPORT, ExportKind::Func, HOOK_IDX);
    if let Some(alias) = maybe_alias {
        exports.export(alias, ExportKind::Func, HOOK_IDX);
    }
    exports.export("__indirect_function_table", ExportKind::Table, 0);
    exports.export("memory", ExportKind::Memory, 0);
    module.section(&exports);

    let mut code = CodeSection::new();
    // library: a leaf.
    let mut library = Function::new([]);
    library.instruction(&Instruction::End);
    code.function(&library);
    // hook: forwards to the library.
    let mut hook = Function::new([]);
    hook.instruction(&Instruction::Call(LIBRARY_IDX));
    hook.instruction(&Instruction::End);
    code.function(&hook);
    // the split's entry: calls the hook.
    let mut split_body = Function::new([]);
    split_body.instruction(&Instruction::Call(HOOK_IDX));
    split_body.instruction(&Instruction::End);
    code.function(&split_body);
    // main
    let mut main = Function::new([]);
    if main_calls_hook {
        main.instruction(&Instruction::Call(HOOK_IDX));
    }
    main.instruction(&Instruction::End);
    code.function(&main);
    module.section(&code);

    let mut linking = LinkingSection::new();
    let mut symbols = SymbolTable::new();
    symbols.table(
        SymbolTable::WASM_SYM_BINDING_LOCAL,
        0,
        Some("__indirect_function_table"),
    );
    linking.symbol_table(&symbols);
    module.section(&linking);

    module.section(&CustomSection {
        name: Cow::Borrowed(magic_constants::LINK_SECTION),
        data: Cow::Borrowed(&[1u8, 1u8, 1u8]),
    });
    module.finish()
}

fn export_names(wasm: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    for payload in Parser::new(0).parse_all(wasm) {
        if let Payload::ExportSection(reader) = payload.expect("valid wasm") {
            for export in reader {
                names.push(export.expect("valid export").name.to_owned());
            }
        }
    }
    names
}

fn defined_functions(wasm: &[u8]) -> usize {
    Parser::new(0)
        .parse_all(wasm)
        .filter(|payload| matches!(payload, Ok(Payload::CodeSectionEntry(_))))
        .count()
}
