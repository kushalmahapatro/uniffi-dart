use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Read;
use std::process::Command;

use anyhow::Result;
use camino::Utf8Path;

use genco::fmt;
use genco::prelude::*;
use serde::{Deserialize, Serialize};
use uniffi_bindgen::BindgenCrateConfigSupplier;
use uniffi_bindgen::Component;
// use uniffi_bindgen::MergeWith;
use self::render::Renderer;
use self::types::TypeHelpersRenderer;
use crate::gen::oracle::DartCodeOracle;
use heck::ToSnakeCase;
use std::fs;
use uniffi_bindgen::interface::AsType;
use uniffi_bindgen::{BindingGenerator, ComponentInterface};

mod callback_interface;
mod code_type;
mod compounds;
mod custom;
mod enums;
mod functions;
mod objects;
mod oracle;
mod primitives;
mod records;
mod render;
pub mod stream;
mod types;

pub use code_type::CodeType;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Config {
    package_name: Option<String>,
    cdylib_name: Option<String>,
    #[serde(default)]
    external_packages: HashMap<String, String>,
    #[serde(default)]
    split_into_parts: bool,
}

impl From<&ComponentInterface> for Config {
    fn from(ci: &ComponentInterface) -> Self {
        Config {
            package_name: Some(ci.namespace().to_owned()),
            cdylib_name: Some(ci.namespace().to_owned()),
            external_packages: HashMap::new(),
            split_into_parts: false,
        }
    }
}

impl Config {
    pub fn package_name(&self) -> String {
        if let Some(package_name) = &self.package_name {
            package_name.clone()
        } else {
            "uniffi".into()
        }
    }

    pub fn cdylib_name(&self) -> String {
        if let Some(cdylib_name) = &self.cdylib_name {
            cdylib_name.clone()
        } else {
            "uniffi".into()
        }
    }
}

pub struct DartWrapper<'a> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    type_renderer: TypeHelpersRenderer<'a>,
}

impl<'a> DartWrapper<'a> {
    pub fn new(ci: &'a ComponentInterface, config: &'a Config) -> Self {
        let type_renderer = TypeHelpersRenderer::new(ci);
        DartWrapper {
            ci,
            config,
            type_renderer,
        }
    }

    fn generate(&self) -> dart::Tokens {
        let package_name = self.config.package_name();
        let libname = self.config.cdylib_name();

        let (type_helper_code, functions_definitions) = &self.type_renderer.render();
        // Use a shared renderer for FFI lookup definitions

        quote! {
            library $package_name;

            $(type_helper_code) // Imports, Types and Type Helper

            $(functions_definitions)

            class _UniffiLib {
                _UniffiLib._();

                static final DynamicLibrary _dylib = _open();

                static DynamicLibrary _open() {
                  if (Platform.isAndroid) return DynamicLibrary.open($(format!("\"${{Directory.current.path}}/lib{libname}.so\"")));
                  if (Platform.isIOS) return DynamicLibrary.executable();
                  if (Platform.isLinux) return DynamicLibrary.open($(format!("\"${{Directory.current.path}}/lib{libname}.so\"")));
                  if (Platform.isMacOS) return DynamicLibrary.open($(format!("\"lib{libname}.dylib\"")));
                  if (Platform.isWindows) return DynamicLibrary.open($(format!("\"{libname}.dll\"")));
                  throw UnsupportedError("Unsupported platform: ${Platform.operatingSystem}");
                }

                static final _UniffiLib instance = _UniffiLib._();

                $(render_uniffi_function_definitions(self.ci))

                static void _checkApiVersion() {
                    final bindingsVersion = $(self.ci.uniffi_contract_version());
                    final scaffoldingVersion = _UniffiLib.instance.$(self.ci.ffi_uniffi_contract_version().name())();
                    if (bindingsVersion != scaffoldingVersion) {
                      throw UniffiInternalError.panicked("UniFFI contract version mismatch: bindings version $bindingsVersion, scaffolding version $scaffoldingVersion");
                    }
                }

                static void _checkApiChecksums() {
                    $(for (name, expected_checksum) in self.ci.iter_checksums() =>
                        if (_UniffiLib.instance.$(name)() != $expected_checksum) {
                          throw UniffiInternalError.panicked("UniFFI API checksum mismatch");
                        }
                    )
                }
            }

            void initialize() {
                _UniffiLib._open();
            }

            void ensureInitialized() {
                _UniffiLib._checkApiVersion();
                _UniffiLib._checkApiChecksums();
            }
        }
    }
}

pub struct DartBindingGenerator;

fn render_uniffi_function_definitions(ci: &ComponentInterface) -> dart::Tokens {
    let mut definitions = quote!();
    let mut defined_functions = HashSet::new();
    for fun in ci.iter_ffi_function_definitions() {
        let fun_name = fun.name().to_owned();
        if !defined_functions.insert(fun_name.clone()) {
            continue;
        }
        let (native_return_type, dart_return_type) = match fun.return_type() {
            Some(return_type) => (
                quote! { $(DartCodeOracle::ffi_native_type_label(Some(return_type), ci)) },
                quote! { $(DartCodeOracle::ffi_dart_type_label(Some(return_type), ci)) },
            ),
            None => (quote! { Void }, quote! { void }),
        };
        let (native_args, dart_args) = {
            let mut native_args = quote!();
            let mut dart_args = quote!();
            for arg in fun.arguments() {
                native_args.append(
                    quote!($(DartCodeOracle::ffi_native_type_label(Some(&arg.type_()), ci)),),
                );
                dart_args.append(
                    quote!($(DartCodeOracle::ffi_dart_type_label(Some(&arg.type_()), ci)),),
                );
            }
            if fun.has_rust_call_status_arg() {
                native_args.append(quote!(Pointer<RustCallStatus>));
                dart_args.append(quote!(Pointer<RustCallStatus>));
            }
            (native_args, dart_args)
        };
        let lookup_fn = quote! {
            _dylib.lookupFunction<
                $native_return_type Function($(&native_args)),
                $(&dart_return_type) Function($(&dart_args))
            >($(format!("\"{fun_name}\"")))
        };
        definitions.append(quote! {
            late final $dart_return_type Function($dart_args) $fun_name = $lookup_fn;
        });
    }
    definitions
}
impl BindingGenerator for DartBindingGenerator {
    type Config = Config;

    fn write_bindings(
        &self,
        settings: &uniffi_bindgen::GenerationSettings,
        components: &[uniffi_bindgen::Component<Self::Config>],
    ) -> Result<()> {
        for Component { ci, config, .. } in components {
            if config.split_into_parts {
                // Prepare directories for parts
                let ns = ci.namespace();
                let base_dir = settings.out_dir.join(ns);
                let records_dir = base_dir.join("records");
                let enums_dir = base_dir.join("enums");
                let objects_dir = base_dir.join("objects");
                let callbacks_dir = base_dir.join("callbacks");
                fs::create_dir_all(&records_dir)?;
                fs::create_dir_all(&enums_dir)?;
                fs::create_dir_all(&objects_dir)?;
                fs::create_dir_all(&callbacks_dir)?;

                // Helper to write a part file with a small header
                let write_part = |rel_path: &camino::Utf8Path, body: dart::Tokens| -> Result<()> {
                    let full_path = settings.out_dir.join(rel_path);
                    if let Some(parent) = full_path.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    let file = std::fs::File::create(&full_path)?;
                    let mut w = fmt::IoWriter::new(file);
                    let mut fmt_cfg = fmt::Config::from_lang::<Dart>();
                    if settings.try_format_code {
                        fmt_cfg = fmt_cfg.with_indentation(fmt::Indentation::Space(2));
                    }
                    let dart_cfg = dart::Config::default();
                    let header = quote!(
                        part of $(format!("'{}.dart'", ns));
                    );
                    let tokens = quote!(
                        $header
                        $body
                    );
                    tokens.format_file(&mut w.as_formatter(&fmt_cfg), &dart_cfg)?;
                    Ok(())
                };

                // Render parts for each definition
                let type_helper = TypeHelpersRenderer::new(ci);

                // Records
                for rec in ci.record_definitions() {
                    let name_snake = rec.name().to_snake_case();
                    let body = records::generate_record(rec, &type_helper);
                    let rel = camino::Utf8PathBuf::from_path_buf(
                        records_dir
                            .join(format!("{name_snake}.dart"))
                            .into_std_path_buf(),
                    )
                    .unwrap();
                    write_part(&rel, body)?;
                }

                // Enums
                for enm in ci.enum_definitions() {
                    let name_snake = enm.name().to_snake_case();
                    let body = enums::generate_enum(enm, &type_helper);
                    let rel = camino::Utf8PathBuf::from_path_buf(
                        enums_dir
                            .join(format!("{name_snake}.dart"))
                            .into_std_path_buf(),
                    )
                    .unwrap();
                    write_part(&rel, body)?;
                }

                // Objects
                for obj in ci.object_definitions() {
                    let name_snake = obj.name().to_snake_case();
                    let body = objects::generate_object(obj, &type_helper);
                    let rel = camino::Utf8PathBuf::from_path_buf(
                        objects_dir
                            .join(format!("{name_snake}.dart"))
                            .into_std_path_buf(),
                    )
                    .unwrap();
                    write_part(&rel, body)?;
                }

                // Callback interfaces
                for cb in ci.callback_interface_definitions() {
                    let name_snake = cb.name().to_snake_case();
                    let cb_codetype = callback_interface::CallbackInterfaceCodeType::new(
                        cb.name().to_string(),
                        cb.as_type(),
                    );
                    let body = <callback_interface::CallbackInterfaceCodeType as render::Renderable>::render_type_helper(&cb_codetype, &type_helper);
                    let rel = camino::Utf8PathBuf::from_path_buf(
                        callbacks_dir
                            .join(format!("{name_snake}.dart"))
                            .into_std_path_buf(),
                    )
                    .unwrap();
                    write_part(&rel, body)?;
                }

                // Build the core file with imports, helpers, and FFI lookups; then include parts
                let modules_to_import: std::collections::BTreeSet<_> = ci
                    .iter_external_types()
                    .map(|ty| {
                        ci.namespace_for_type(ty)
                            .expect("external type should have module_path")
                    })
                    .collect();

                // Build part directives
                let mut part_directives = quote!();
                for rec in ci.record_definitions() {
                    let name_snake = rec.name().to_snake_case();
                    part_directives
                        .append(quote!($(format!("part '{ns}/records/{name_snake}.dart'"));));
                }
                for enm in ci.enum_definitions() {
                    let name_snake = enm.name().to_snake_case();
                    part_directives
                        .append(quote!($(format!("part '{ns}/enums/{name_snake}.dart'"));));
                }
                for obj in ci.object_definitions() {
                    let name_snake = obj.name().to_snake_case();
                    part_directives
                        .append(quote!($(format!("part '{ns}/objects/{name_snake}.dart'"));));
                }
                for cb in ci.callback_interface_definitions() {
                    let name_snake = cb.name().to_snake_case();
                    part_directives
                        .append(quote!($(format!("part '{ns}/callbacks/{name_snake}.dart'"));));
                }

                // Core helpers largely mirror TypeHelpersRenderer::render, without embedding types
                let core_tokens = quote! {
                    library $(config.package_name());

                    import "dart:async";
                    import "dart:convert";
                    import "dart:ffi";
                    import "dart:io" show Platform, File, Directory;
                    import "dart:isolate";
                    import "dart:typed_data";
                    import "package:ffi/ffi.dart";
                    $( for imp in modules_to_import {
                        $(format!("import \"{}.dart\"", imp));
                        $(format!("import \"{}.dart\"", imp)) as $imp;
                    })

                    $part_directives

                    class UniffiInternalError implements Exception {
                        static const int bufferOverflow = 0;
                        static const int incompleteData = 1;
                        static const int unexpectedOptionalTag = 2;
                        static const int unexpectedEnumCase = 3;
                        static const int unexpectedNullPointer = 4;
                        static const int unexpectedRustCallStatusCode = 5;
                        static const int unexpectedRustCallError = 6;
                        static const int unexpectedStaleHandle = 7;
                        static const int rustPanic = 8;

                        final int errorCode;
                        final String? panicMessage;

                        const UniffiInternalError(this.errorCode, this.panicMessage);

                        static UniffiInternalError panicked(String message) {
                          return UniffiInternalError(rustPanic, message);
                        }

                        @override
                        String toString() {
                          switch (errorCode) {
                            case bufferOverflow:
                              return "UniFfi::BufferOverflow";
                            case incompleteData:
                              return "UniFfi::IncompleteData";
                            case unexpectedOptionalTag:
                              return "UniFfi::UnexpectedOptionalTag";
                            case unexpectedEnumCase:
                              return "UniFfi::UnexpectedEnumCase";
                            case unexpectedNullPointer:
                              return "UniFfi::UnexpectedNullPointer";
                            case unexpectedRustCallStatusCode:
                              return "UniFfi::UnexpectedRustCallStatusCode";
                            case unexpectedRustCallError:
                              return "UniFfi::UnexpectedRustCallError";
                            case unexpectedStaleHandle:
                              return "UniFfi::UnexpectedStaleHandle";
                            case rustPanic:
                              return $[str](UniFfi::rustPanic: $panicMessage);
                            default:
                              return $[str](UniFfi::UnknownError: $errorCode);
                          }
                        }
                    }

                    const int CALL_SUCCESS = 0;
                    const int CALL_ERROR = 1;
                    const int CALL_UNEXPECTED_ERROR = 2;

                    final class RustCallStatus extends Struct {
                        @Int8()
                        external int code;

                        external RustBuffer errorBuf;
                    }

                    void checkCallStatus(UniffiRustCallStatusErrorHandler errorHandler, Pointer<RustCallStatus> status) {
                        if (status.ref.code == CALL_SUCCESS) {
                          return;
                        } else if (status.ref.code == CALL_ERROR) {
                          throw errorHandler.lift(status.ref.errorBuf);
                        } else if (status.ref.code == CALL_UNEXPECTED_ERROR) {
                          if (status.ref.errorBuf.len > 0) {
                            throw UniffiInternalError.panicked(FfiConverterString.lift(status.ref.errorBuf));
                          } else {
                            throw UniffiInternalError.panicked("Rust panic");
                          }
                        } else {
                          throw UniffiInternalError.panicked("Unexpected RustCallStatus code: ${status.ref.code}");
                        }
                    }

                    T rustCall<T>(T Function(Pointer<RustCallStatus>) callback, [UniffiRustCallStatusErrorHandler? errorHandler]) {
                        final status = calloc<RustCallStatus>();
                        try {
                          final result = callback(status);
                          checkCallStatus(errorHandler ?? NullRustCallStatusErrorHandler(), status);
                          return result;
                        } finally {
                          calloc.free(status);
                        }
                    }

                    class NullRustCallStatusErrorHandler extends UniffiRustCallStatusErrorHandler {
                        @override
                        Exception lift(RustBuffer errorBuf) {
                          errorBuf.free();
                          return Exception(UniffiInternalError.panicked("Unexpected CALL_ERROR"));
                        }
                    }

                    abstract class UniffiRustCallStatusErrorHandler {
                        Exception lift(RustBuffer errorBuf);
                    }

                    final class RustBuffer extends Struct {
                        @Uint64()
                        external int capacity;
                        @Uint64()
                        external int len;
                        external Pointer<Uint8> data;

                        static RustBuffer alloc(int size) {
                          return rustCall((status) => $(DartCodeOracle::find_lib_instance()).$(ci.ffi_rustbuffer_alloc().name())(size, status));
                        }

                        static RustBuffer fromBytes(ForeignBytes bytes) {
                          return rustCall((status) => $(DartCodeOracle::find_lib_instance()).$(ci.ffi_rustbuffer_from_bytes().name())(bytes, status));
                        }

                        void free() {
                          rustCall((status) => $(DartCodeOracle::find_lib_instance()).$(ci.ffi_rustbuffer_free().name())(this, status));
                        }

                        RustBuffer reserve(int additionalCapacity) {
                          return rustCall((status) => $(DartCodeOracle::find_lib_instance()).$(ci.ffi_rustbuffer_reserve().name())(this, additionalCapacity, status));
                        }

                        Uint8List asUint8List() {
                          final dataList = data.asTypedList(len);
                          final byteData = ByteData.sublistView(dataList);
                          return Uint8List.view(byteData.buffer);
                        }
                    }

                    RustBuffer toRustBuffer(Uint8List data) {
                        final length = data.length;
                        final Pointer<Uint8> frameData = calloc<Uint8>(length);
                        final pointerList = frameData.asTypedList(length);
                        pointerList.setAll(0, data);
                        final bytes = calloc<ForeignBytes>();
                        bytes.ref.len = length;
                        bytes.ref.data = frameData;
                        return RustBuffer.fromBytes(bytes.ref);
                    }

                    final class ForeignBytes extends Struct {
                        @Int32()
                        external int len;
                        external Pointer<Uint8> data;
                        void free() { calloc.free(data); }
                    }

                    class LiftRetVal<T> {
                        final T value;
                        final int bytesRead;
                        const LiftRetVal(this.value, this.bytesRead);
                        LiftRetVal<T> copyWithOffset(int offset) => LiftRetVal(value, bytesRead + offset);
                    }

                    const int UNIFFI_RUST_FUTURE_POLL_READY = 0;
                    const int UNIFFI_RUST_FUTURE_POLL_MAYBE_READY = 1;
                    typedef UniffiRustFutureContinuationCallback = Void Function(Uint64, Int8);

                    Future<T> uniffiRustCallAsync<T, F>(
                        Pointer<Void> Function() rustFutureFunc,
                        void Function(Pointer<Void>, Pointer<NativeFunction<UniffiRustFutureContinuationCallback>>, Pointer<Void>) pollFunc,
                        F Function(Pointer<Void>, Pointer<RustCallStatus>) completeFunc,
                        void Function(Pointer<Void>) freeFunc,
                        T Function(F) liftFunc, [
                        UniffiRustCallStatusErrorHandler? errorHandler,
                    ]) async {
                        final rustFuture = rustFutureFunc();
                        final completer = Completer<int>();
                        late final NativeCallable<UniffiRustFutureContinuationCallback> callback;
                        void poll() {
                          pollFunc(
                            rustFuture,
                            callback.nativeFunction,
                            Pointer<Void>.fromAddress(0),
                          );
                        }
                        void onResponse(int _idx, int pollResult) {
                          if (pollResult == UNIFFI_RUST_FUTURE_POLL_READY) {
                            completer.complete(pollResult);
                          } else {
                            poll();
                          }
                        }
                        callback = NativeCallable<UniffiRustFutureContinuationCallback>.listener(onResponse);
                        try {
                          poll();
                          await completer.future;
                          callback.close();
                          final status = calloc<RustCallStatus>();
                          try {
                            final result = completeFunc(rustFuture, status);
                            return liftFunc(result);
                          } finally {
                            calloc.free(status);
                          }
                        } finally {
                          freeFunc(rustFuture);
                        }
                    }

                    class UniffiHandleMap<T> {
                        final Map<int, T> _map = {};
                        int _counter = 0;
                        int insert(T obj) { final handle = _counter++; _map[handle] = obj; return handle; }
                        T get(int handle) { final obj = _map[handle]; if (obj == null) { throw UniffiInternalError(UniffiInternalError.unexpectedStaleHandle, "Handle not found"); } return obj; }
                        void remove(int handle) { if (_map.remove(handle) == null) { throw UniffiInternalError(UniffiInternalError.unexpectedStaleHandle, "Handle not found"); } }
                    }

                    class _UniffiLib {
                        _UniffiLib._();
                        static final DynamicLibrary _dylib = _open();
                        static DynamicLibrary _open() {
                          if (Platform.isAndroid) return DynamicLibrary.open($(format!("\"${{Directory.current.path}}/lib{}.so\"", ci.namespace())));
                          if (Platform.isIOS) return DynamicLibrary.executable();
                          if (Platform.isLinux) return DynamicLibrary.open($(format!("\"${{Directory.current.path}}/lib{}.so\"", ci.namespace())));
                          if (Platform.isMacOS) return DynamicLibrary.open($(format!("\"lib{}.dylib\"", ci.namespace())));
                          if (Platform.isWindows) return DynamicLibrary.open($(format!("\"{}.dll\"", ci.namespace())));
                          throw UnsupportedError("Unsupported platform: ${Platform.operatingSystem}");
                        }
                        static final _UniffiLib instance = _UniffiLib._();
                        $(render_uniffi_function_definitions(ci))
                        static void _checkApiVersion() {
                          final bindingsVersion = $(ci.uniffi_contract_version());
                          final scaffoldingVersion = _UniffiLib.instance.$(ci.ffi_uniffi_contract_version().name())();
                          if (bindingsVersion != scaffoldingVersion) {
                            throw UniffiInternalError.panicked("UniFFI contract version mismatch: bindings version $bindingsVersion, scaffolding version $scaffoldingVersion");
                          }
                        }
                        static void _checkApiChecksums() {
                          $(for (name, expected_checksum) in ci.iter_checksums() =>
                              if (_UniffiLib.instance.$(name)() != $expected_checksum) {
                                throw UniffiInternalError.panicked("UniFFI API checksum mismatch");
                              }
                          )
                        }
                    }

                    void initialize() { _UniffiLib._open(); }
                    void ensureInitialized() { _UniffiLib._checkApiVersion(); _UniffiLib._checkApiChecksums(); }
                };

                // Write core file
                let core_filename = settings.out_dir.join(format!("{}.dart", ci.namespace()));
                let core_file = std::fs::File::create(core_filename)?;
                let mut w = fmt::IoWriter::new(core_file);
                let mut fmt_cfg = fmt::Config::from_lang::<Dart>();
                if settings.try_format_code {
                    fmt_cfg = fmt_cfg.with_indentation(fmt::Indentation::Space(2));
                }
                let dart_cfg = dart::Config::default();
                core_tokens.format_file(&mut w.as_formatter(&fmt_cfg), &dart_cfg)?;
            } else {
                let filename = settings.out_dir.join(format!("{}.dart", ci.namespace()));
                let tokens = DartWrapper::new(ci, config).generate();
                let file = std::fs::File::create(filename)?;
                let mut w = fmt::IoWriter::new(file);
                let mut fmt = fmt::Config::from_lang::<Dart>();
                if settings.try_format_code {
                    fmt = fmt.with_indentation(fmt::Indentation::Space(2));
                }
                let config = dart::Config::default();
                tokens.format_file(&mut w.as_formatter(&fmt), &config)?;
            }
        }

        // Run full Dart formatter on the output directory as a best-effort step.
        // This is non-fatal: failures will only emit a warning.
        let mut format_command = Command::new("dart");
        format_command
            .current_dir(&settings.out_dir)
            .arg("format")
            .arg(".");
        match format_command.spawn().and_then(|mut c| c.wait()) {
            Ok(status) if status.success() => {}
            Ok(_) | Err(_) => {
                println!(
                    "WARNING: dart format failed or is unavailable; proceeding without full formatting"
                );
            }
        }
        Ok(())
    }

    fn new_config(&self, root_toml: &toml::value::Value) -> Result<Self::Config> {
        Ok(
            match root_toml.get("bindings").and_then(|b| b.get("dart")) {
                Some(v) => v.clone().try_into()?,
                None => Default::default(),
            },
        )
    }

    fn update_component_configs(
        &self,
        settings: &uniffi_bindgen::GenerationSettings,
        components: &mut Vec<uniffi_bindgen::Component<Self::Config>>,
    ) -> Result<()> {
        for c in &mut *components {
            c.config.cdylib_name.get_or_insert_with(|| {
                settings
                    .cdylib
                    .clone()
                    .unwrap_or_else(|| format!("uniffi_{}", c.ci.namespace()))
            });
        }
        Ok(())
    }
}

pub struct LocalConfigSupplier(String);
impl BindgenCrateConfigSupplier for LocalConfigSupplier {
    fn get_udl(&self, _crate_name: &str, _udl_name: &str) -> Result<String> {
        let file = std::fs::File::open(self.0.clone())?;
        let mut reader = std::io::BufReader::new(file);
        let mut content = String::new();
        reader.read_to_string(&mut content)?;
        Ok(content)
    }
}

pub fn generate_dart_bindings(
    udl_file: &Utf8Path,
    config_file_override: Option<&Utf8Path>,
    out_dir_override: Option<&Utf8Path>,
    library_file: &Utf8Path,
    library_mode: bool,
) -> anyhow::Result<()> {
    if library_mode {
        uniffi_bindgen::library_mode::generate_bindings(
            library_file,
            None,
            &DartBindingGenerator {},
            &LocalConfigSupplier(udl_file.to_string()),
            None,
            out_dir_override.unwrap(),
            true,
        )?;
        Ok(())
    } else {
        uniffi_bindgen::generate_external_bindings(
            &DartBindingGenerator {},
            udl_file,
            config_file_override,
            out_dir_override,
            Some(library_file),
            None,
            true,
        )
    }
}
