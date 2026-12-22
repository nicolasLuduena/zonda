use std::collections::BTreeSet;
use std::path::Path;

use bytemuck::{Pod, Zeroable};
use zonda_doc::{
    DocError, EvaluatedShaderPass, MAX_WGSL_AST_CONSTANTS, MAX_WGSL_AST_EXPRESSIONS,
    MAX_WGSL_AST_FUNCTIONS, MAX_WGSL_AST_GLOBALS, MAX_WGSL_AST_STATEMENTS, MAX_WGSL_AST_TYPES,
    MAX_WGSL_SHADER_BYTES, SHADER_EFFECT_UNIFORM_BYTES, ShaderKind, ShaderSource,
    read_bounded_wgsl_file, resolve_project_shader_path, sha256_bytes, validate_wgsl_text_bounds,
};

use crate::error::RenderError;

/// Maximum number of cached runtime shader modules per `SceneRenderer` device lifecycle.
pub(crate) const MAX_CACHED_RUNTIME_MODULES: usize = 128;

/// Maximum number of cached `(shader_hash, kind, format)` runtime pipelines per device lifecycle.
pub(crate) const MAX_CACHED_RUNTIME_PIPELINES: usize = 256;

/// Uniform payload exposed to runtime `.wgsl` filter and transition fragment shaders at
/// `@group(0) @binding(0)` (96 bytes, 16-byte aligned).
///
/// The input textures of these shaders hold straight sRGB color. They return premultiplied color.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct EffectUniforms {
    /// `x = progress (0..=1)`, `y = effective opacity (0..=1)`,
    /// `z = srgb_blend (> 0.5 => premultiplied sRGB, else premultiplied linear)`,
    /// `w = time_secs`.
    pub control: [f32; 4],
    /// `xy = output target width/height`, `zw = source width/height`.
    pub resolution: [f32; 4],
    /// Packed typed uniform parameter slots `p0..p3`.
    pub params: [[f32; 4]; 4],
}

const _: () = assert!(std::mem::size_of::<EffectUniforms>() == SHADER_EFFECT_UNIFORM_BYTES as usize);

/// Cache key identifying a compiled runtime `wgpu::ShaderModule`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RuntimeShaderKey {
    pub shader_hash: String,
    pub kind: ShaderKind,
}

/// Cache key identifying a compiled runtime `wgpu::RenderPipeline` per `(shader_hash, kind, format)`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RuntimePipelineKey {
    pub shader_hash: String,
    pub kind: ShaderKind,
    pub format: wgpu::TextureFormat,
}

/// Enforces pre-parse byte-size/nesting bounds, `naga` WGSL parsing, AST complexity bounds,
/// `naga::valid::Validator` semantic validation, and strict entry-point & bind-group contract
/// verification BEFORE handing any untrusted `.wgsl` source to `wgpu`.
///
/// Returns the lowercase 64-character SHA-256 hex digest of `source` on success.
pub fn validate_runtime_wgsl(
    source: &str,
    expected_kind: ShaderKind,
    max_bytes: usize,
) -> Result<String, RenderError> {
    let effective_max = max_bytes.min(MAX_WGSL_SHADER_BYTES);
    match validate_wgsl_text_bounds(source, effective_max) {
        Ok(()) => {}
        Err(DocError::FileTooLarge { actual, max }) => {
            return Err(RenderError::ShaderTooLarge { actual, max });
        }
        Err(DocError::NestingTooDeep { max_depth }) => {
            return Err(RenderError::ShaderComplexityExceeded {
                reason: format!("WGSL delimiter nesting depth exceeded {max_depth}"),
            });
        }
        Err(err) => {
            return Err(RenderError::InvalidShaderSyntax {
                message: err.to_string(),
            });
        }
    }

    let module =
        naga::front::wgsl::parse_str(source).map_err(|err| RenderError::InvalidShaderSyntax {
            message: err.message().to_string(),
        })?;

    validate_ast_bounds(&module)?;

    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    );
    let _info = validator
        .validate(&module)
        .map_err(|err| RenderError::InvalidShaderSyntax {
            message: err.to_string(),
        })?;

    validate_contract(&module, expected_kind)?;

    Ok(sha256_bytes(source.as_bytes()))
}

/// Loads (when file-backed, with canonical path-traversal & pre-read size guards), verifies
/// optional SHA-256 integrity, and validates an [`EvaluatedShaderPass`]'s `.wgsl` source via `naga`.
///
/// Returns `(validated_wgsl_source, sha256_hex)`.
pub(crate) fn resolve_and_validate_shader_pass(
    project_dir: &Path,
    pass: &EvaluatedShaderPass,
) -> Result<(String, String), RenderError> {
    let wgsl = match &pass.source {
        ShaderSource::Inline { wgsl } => wgsl.clone(),
        ShaderSource::AssetFile { path } => {
            let resolved = resolve_project_shader_path(project_dir, path)?;
            match read_bounded_wgsl_file(&resolved, MAX_WGSL_SHADER_BYTES) {
                Ok(text) => text,
                Err(DocError::FileTooLarge { actual, max }) => {
                    return Err(RenderError::ShaderTooLarge { actual, max });
                }
                Err(DocError::NestingTooDeep { max_depth }) => {
                    return Err(RenderError::ShaderComplexityExceeded {
                        reason: format!("WGSL delimiter nesting depth exceeded {max_depth}"),
                    });
                }
                Err(other) => return Err(RenderError::Doc(other)),
            }
        }
    };

    let actual_hash = validate_runtime_wgsl(&wgsl, pass.kind, MAX_WGSL_SHADER_BYTES)?;
    if let Some(expected) = &pass.expected_sha256
        && *expected != actual_hash
    {
        return Err(RenderError::ShaderHashMismatch {
            expected: expected.clone(),
            actual: actual_hash,
        });
    }

    Ok((wgsl, actual_hash))
}

/// Compiles an already-`naga`-validated WGSL fragment shader into a `wgpu::ShaderModule` wrapped
/// in `wgpu` validation/internal/OOM error scopes so GPU device state can never be poisoned.
pub(crate) fn compile_runtime_module_checked(
    device: &wgpu::Device,
    kind: ShaderKind,
    wgsl_source: &str,
) -> Result<wgpu::ShaderModule, RenderError> {
    let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let internal_scope = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let val_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

    let label = match kind {
        ShaderKind::Filter => "zonda-render runtime filter shader",
        ShaderKind::Transition => "zonda-render runtime transition shader",
    };
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(wgsl_source.into()),
    });

    if let Some(err) = pollster::block_on(val_scope.pop()) {
        let _ = pollster::block_on(internal_scope.pop());
        let _ = pollster::block_on(oom_scope.pop());
        return Err(RenderError::ShaderCompile {
            reason: format!("wgpu validation rejected runtime shader: {err}"),
        });
    }
    if let Some(err) = pollster::block_on(internal_scope.pop()) {
        let _ = pollster::block_on(oom_scope.pop());
        return Err(RenderError::ShaderCompile {
            reason: format!("wgpu internal error compiling runtime shader: {err}"),
        });
    }
    if let Some(err) = pollster::block_on(oom_scope.pop()) {
        return Err(RenderError::ShaderCompile {
            reason: format!("wgpu out of memory compiling runtime shader: {err}"),
        });
    }

    Ok(module)
}

/// Compiles a runtime `wgpu::RenderPipeline` targeting `format` wrapped in `wgpu` error scopes so
/// any backend rejection fails with a structured error and never poisons the GPU device.
pub(crate) fn compile_runtime_pipeline_checked(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    vertex_module: &wgpu::ShaderModule,
    fragment_module: &wgpu::ShaderModule,
    kind: ShaderKind,
    format: wgpu::TextureFormat,
) -> Result<wgpu::RenderPipeline, RenderError> {
    let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let internal_scope = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let val_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

    let label = match kind {
        ShaderKind::Filter => "zonda-render runtime filter pipeline",
        ShaderKind::Transition => "zonda-render runtime transition pipeline",
    };
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: vertex_module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: fragment_module,
            entry_point: Some(kind.entry_point()),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });

    if let Some(err) = pollster::block_on(val_scope.pop()) {
        let _ = pollster::block_on(internal_scope.pop());
        let _ = pollster::block_on(oom_scope.pop());
        return Err(RenderError::ShaderCompile {
            reason: format!("wgpu validation rejected runtime pipeline: {err}"),
        });
    }
    if let Some(err) = pollster::block_on(internal_scope.pop()) {
        let _ = pollster::block_on(oom_scope.pop());
        return Err(RenderError::ShaderCompile {
            reason: format!("wgpu internal error creating runtime pipeline: {err}"),
        });
    }
    if let Some(err) = pollster::block_on(oom_scope.pop()) {
        return Err(RenderError::ShaderCompile {
            reason: format!("wgpu out of memory creating runtime pipeline: {err}"),
        });
    }

    Ok(pipeline)
}

fn validate_ast_bounds(module: &naga::Module) -> Result<(), RenderError> {
    if module.types.len() > MAX_WGSL_AST_TYPES {
        return Err(RenderError::ShaderComplexityExceeded {
            reason: format!(
                "WGSL type count ({}) exceeds limit ({MAX_WGSL_AST_TYPES})",
                module.types.len()
            ),
        });
    }
    if module.constants.len() > MAX_WGSL_AST_CONSTANTS {
        return Err(RenderError::ShaderComplexityExceeded {
            reason: format!(
                "WGSL constant count ({}) exceeds limit ({MAX_WGSL_AST_CONSTANTS})",
                module.constants.len()
            ),
        });
    }
    if !module.overrides.is_empty() {
        return Err(RenderError::ShaderContractMismatch {
            reason: "WGSL pipeline-overridable constants (`override`) are forbidden in runtime shaders".to_string(),
        });
    }
    if module.global_variables.len() > MAX_WGSL_AST_GLOBALS {
        return Err(RenderError::ShaderComplexityExceeded {
            reason: format!(
                "WGSL global variable count ({}) exceeds limit ({MAX_WGSL_AST_GLOBALS})",
                module.global_variables.len()
            ),
        });
    }
    if module.functions.len() > MAX_WGSL_AST_FUNCTIONS {
        return Err(RenderError::ShaderComplexityExceeded {
            reason: format!(
                "WGSL helper function count ({}) exceeds limit ({MAX_WGSL_AST_FUNCTIONS})",
                module.functions.len()
            ),
        });
    }

    let mut total_expressions: usize = 0;
    let mut total_statements: usize = 0;
    for (_, func) in module.functions.iter() {
        total_expressions = total_expressions.saturating_add(func.expressions.len());
        total_statements = total_statements.saturating_add(count_block_statements(&func.body));
    }
    for ep in &module.entry_points {
        total_expressions = total_expressions.saturating_add(ep.function.expressions.len());
        total_statements =
            total_statements.saturating_add(count_block_statements(&ep.function.body));
    }
    if total_expressions > MAX_WGSL_AST_EXPRESSIONS {
        return Err(RenderError::ShaderComplexityExceeded {
            reason: format!(
                "WGSL expression count ({total_expressions}) exceeds limit ({MAX_WGSL_AST_EXPRESSIONS})"
            ),
        });
    }
    if total_statements > MAX_WGSL_AST_STATEMENTS {
        return Err(RenderError::ShaderComplexityExceeded {
            reason: format!(
                "WGSL statement count ({total_statements}) exceeds limit ({MAX_WGSL_AST_STATEMENTS})"
            ),
        });
    }
    Ok(())
}

fn count_block_statements(block: &naga::Block) -> usize {
    let mut count: usize = 0;
    for stmt in block.iter() {
        count = count.saturating_add(1);
        match stmt {
            naga::Statement::Block(inner) => {
                count = count.saturating_add(count_block_statements(inner));
            }
            naga::Statement::If { accept, reject, .. } => {
                count = count.saturating_add(count_block_statements(accept));
                count = count.saturating_add(count_block_statements(reject));
            }
            naga::Statement::Switch { cases, .. } => {
                for case in cases {
                    count = count.saturating_add(count_block_statements(&case.body));
                }
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => {
                count = count.saturating_add(count_block_statements(body));
                count = count.saturating_add(count_block_statements(continuing));
            }
            _ => {}
        }
    }
    count
}

fn validate_contract(module: &naga::Module, expected_kind: ShaderKind) -> Result<(), RenderError> {
    if module.entry_points.len() != 1 {
        return Err(RenderError::ShaderContractMismatch {
            reason: format!(
                "runtime WGSL shader must define exactly 1 fragment entry point (found {})",
                module.entry_points.len()
            ),
        });
    }

    let Some(ep) = module.entry_points.first() else {
        return Err(RenderError::ShaderContractMismatch {
            reason: "runtime WGSL shader is missing required fragment entry point".to_string(),
        });
    };
    if ep.stage != naga::ShaderStage::Fragment {
        return Err(RenderError::ShaderContractMismatch {
            reason: format!(
                "runtime WGSL entry point `{}` must be `@fragment` (found `{:?}`)",
                ep.name, ep.stage
            ),
        });
    }
    let required_ep = expected_kind.entry_point();
    if ep.name != required_ep {
        return Err(RenderError::ShaderContractMismatch {
            reason: format!(
                "entry point mismatch: expected `{required_ep}`, found `{}`",
                ep.name
            ),
        });
    }

    let mut saw_uv_location_0 = false;
    for arg in &ep.function.arguments {
        validate_entry_input_binding(module, arg.ty, arg.binding.as_ref(), &mut saw_uv_location_0)?;
    }
    if !saw_uv_location_0 {
        return Err(RenderError::ShaderContractMismatch {
            reason: "fragment entry point must accept `@location(0) uv: vec2<f32>`".to_string(),
        });
    }

    let Some(result) = ep.function.result.as_ref() else {
        return Err(RenderError::ShaderContractMismatch {
            reason: "fragment entry point must return `@location(0) vec4<f32>`".to_string(),
        });
    };
    validate_fragment_output(module, result.ty, result.binding.as_ref())?;

    let gctx = module.to_ctx();
    let mut seen_bindings: BTreeSet<(u32, u32)> = BTreeSet::new();
    for (_, gv) in module.global_variables.iter() {
        match gv.space {
            naga::AddressSpace::Private => {
                if gv.binding.is_some() {
                    return Err(RenderError::ShaderContractMismatch {
                        reason: "private global variable cannot declare a resource binding"
                            .to_string(),
                    });
                }
                continue;
            }
            naga::AddressSpace::Uniform | naga::AddressSpace::Handle => {}
            other => {
                return Err(RenderError::ShaderContractMismatch {
                    reason: format!(
                        "forbidden WGSL global address space `{other:?}` in runtime shader"
                    ),
                });
            }
        }

        let Some(rb) = gv.binding else {
            return Err(RenderError::ShaderContractMismatch {
                reason: "uniform/handle global variable must declare `@group` and `@binding`"
                    .to_string(),
            });
        };
        if !seen_bindings.insert((rb.group, rb.binding)) {
            return Err(RenderError::ShaderContractMismatch {
                reason: format!(
                    "duplicate resource binding `@group({}) @binding({})`",
                    rb.group, rb.binding
                ),
            });
        }

        let ty = &module.types[gv.ty];
        match (expected_kind, rb.group, rb.binding) {
            (_, 0, 0) => {
                if gv.space != naga::AddressSpace::Uniform {
                    return Err(RenderError::ShaderContractMismatch {
                        reason: "`@group(0) @binding(0)` must be `var<uniform>`".to_string(),
                    });
                }
                let Some(byte_size) = ty.inner.try_size(gctx) else {
                    return Err(RenderError::ShaderContractMismatch {
                        reason: "`@group(0) @binding(0)` uniform must be statically sized"
                            .to_string(),
                    });
                };
                if byte_size == 0 || byte_size > SHADER_EFFECT_UNIFORM_BYTES {
                    return Err(RenderError::ShaderContractMismatch {
                        reason: format!(
                            "`@group(0) @binding(0)` uniform size ({byte_size} bytes) must be within 1..={SHADER_EFFECT_UNIFORM_BYTES} bytes"
                        ),
                    });
                }
            }
            (ShaderKind::Filter, 1, 0) | (ShaderKind::Transition, 1, 0 | 1) => {
                if gv.space != naga::AddressSpace::Handle || !is_sampled_2d_f32_texture(&ty.inner) {
                    return Err(RenderError::ShaderContractMismatch {
                        reason: format!(
                            "`@group({}) @binding({})` must be `texture_2d<f32>`",
                            rb.group, rb.binding
                        ),
                    });
                }
            }
            (ShaderKind::Filter, 1, 1) | (ShaderKind::Transition, 1, 2) => {
                if gv.space != naga::AddressSpace::Handle || !is_filtering_sampler(&ty.inner) {
                    return Err(RenderError::ShaderContractMismatch {
                        reason: format!(
                            "`@group({}) @binding({})` must be `sampler`",
                            rb.group, rb.binding
                        ),
                    });
                }
            }
            _ => {
                return Err(RenderError::ShaderContractMismatch {
                    reason: format!(
                        "unexpected resource binding `@group({}) @binding({})` for `{expected_kind:?}` shader contract",
                        rb.group, rb.binding
                    ),
                });
            }
        }
    }

    let required: &[(u32, u32)] = match expected_kind {
        ShaderKind::Filter => &[(0, 0), (1, 0), (1, 1)],
        ShaderKind::Transition => &[(0, 0), (1, 0), (1, 1), (1, 2)],
    };
    for &req in required {
        if !seen_bindings.contains(&req) {
            return Err(RenderError::ShaderContractMismatch {
                reason: format!(
                    "missing required resource binding `@group({}) @binding({})` for `{expected_kind:?}` shader contract",
                    req.0, req.1
                ),
            });
        }
    }

    Ok(())
}

fn validate_entry_input_binding(
    module: &naga::Module,
    ty_handle: naga::Handle<naga::Type>,
    binding: Option<&naga::Binding>,
    saw_uv_location_0: &mut bool,
) -> Result<(), RenderError> {
    let ty = &module.types[ty_handle];
    if let naga::TypeInner::Struct { members, .. } = &ty.inner {
        if binding.is_some() {
            return Err(RenderError::ShaderContractMismatch {
                reason: "struct fragment input cannot carry a top-level binding".to_string(),
            });
        }
        for member in members {
            validate_single_input_leaf(
                module,
                member.ty,
                member.binding.as_ref(),
                saw_uv_location_0,
            )?;
        }
        Ok(())
    } else {
        validate_single_input_leaf(module, ty_handle, binding, saw_uv_location_0)
    }
}

fn validate_single_input_leaf(
    module: &naga::Module,
    ty_handle: naga::Handle<naga::Type>,
    binding: Option<&naga::Binding>,
    saw_uv_location_0: &mut bool,
) -> Result<(), RenderError> {
    let ty = &module.types[ty_handle];
    match binding {
        Some(naga::Binding::Location { location: 0, .. }) => {
            if !is_vec_f32(&ty.inner, naga::VectorSize::Bi) {
                return Err(RenderError::ShaderContractMismatch {
                    reason: "`@location(0)` fragment input must have type `vec2<f32>`".to_string(),
                });
            }
            *saw_uv_location_0 = true;
            Ok(())
        }
        Some(naga::Binding::BuiltIn(naga::BuiltIn::Position { .. })) => {
            if !is_vec_f32(&ty.inner, naga::VectorSize::Quad) {
                return Err(RenderError::ShaderContractMismatch {
                    reason: "`@builtin(position)` fragment input must have type `vec4<f32>`"
                        .to_string(),
                });
            }
            Ok(())
        }
        other => Err(RenderError::ShaderContractMismatch {
            reason: format!(
                "unsupported fragment input binding `{other:?}` (only `@location(0) vec2<f32>` and optional `@builtin(position) vec4<f32>` are allowed)"
            ),
        }),
    }
}

fn validate_fragment_output(
    module: &naga::Module,
    ty_handle: naga::Handle<naga::Type>,
    binding: Option<&naga::Binding>,
) -> Result<(), RenderError> {
    let ty = &module.types[ty_handle];
    match binding {
        Some(naga::Binding::Location { location: 0, .. })
            if is_vec_f32(&ty.inner, naga::VectorSize::Quad) =>
        {
            Ok(())
        }
        _ => Err(RenderError::ShaderContractMismatch {
            reason: "fragment entry point must return `@location(0) vec4<f32>`".to_string(),
        }),
    }
}

fn is_vec_f32(inner: &naga::TypeInner, expected_size: naga::VectorSize) -> bool {
    matches!(
        inner,
        naga::TypeInner::Vector {
            size,
            scalar: naga::Scalar {
                kind: naga::ScalarKind::Float,
                width: 4,
            },
        } if *size == expected_size
    )
}

fn is_sampled_2d_f32_texture(inner: &naga::TypeInner) -> bool {
    matches!(
        inner,
        naga::TypeInner::Image {
            dim: naga::ImageDimension::D2,
            arrayed: false,
            class: naga::ImageClass::Sampled {
                kind: naga::ScalarKind::Float,
                multi: false,
            },
        }
    )
}

fn is_filtering_sampler(inner: &naga::TypeInner) -> bool {
    matches!(inner, naga::TypeInner::Sampler { comparison: false })
}
