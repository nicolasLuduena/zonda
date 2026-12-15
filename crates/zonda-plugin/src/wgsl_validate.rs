use std::collections::BTreeSet;

use zonda_doc::{
    DocError, MAX_WGSL_AST_CONSTANTS, MAX_WGSL_AST_EXPRESSIONS, MAX_WGSL_AST_FUNCTIONS,
    MAX_WGSL_AST_GLOBALS, MAX_WGSL_AST_STATEMENTS, MAX_WGSL_AST_TYPES, MAX_WGSL_SHADER_BYTES,
    SHADER_EFFECT_UNIFORM_BYTES, ShaderKind, sha256_bytes, validate_wgsl_text_bounds,
};

use crate::error::PluginError;

/// Strict pre-parse, AST-complexity, and bind-group/entry-point validation for untrusted runtime
/// `.wgsl` filter and transition shaders inside `zonda-plugin` (before `wgpu` ever sees them).
///
/// Returns the lowercase 64-character SHA-256 hex digest of `source` on success.
pub fn validate_wgsl_shader_source(
    source: &str,
    expected_kind: ShaderKind,
    max_bytes: usize,
) -> Result<String, PluginError> {
    let effective_max = max_bytes.min(MAX_WGSL_SHADER_BYTES);
    match validate_wgsl_text_bounds(source, effective_max) {
        Ok(()) => {}
        Err(DocError::FileTooLarge { actual, max }) => {
            return Err(PluginError::ShaderTooLarge { actual, max });
        }
        Err(err) => {
            return Err(PluginError::InvalidShader {
                reason: err.to_string(),
            });
        }
    }

    let module = naga::front::wgsl::parse_str(source).map_err(|err| PluginError::InvalidShader {
        reason: format!("WGSL syntax error: {}", err.message()),
    })?;

    validate_ast_bounds(&module)?;

    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    );
    let _info = validator
        .validate(&module)
        .map_err(|err| PluginError::InvalidShader {
            reason: format!("naga validation error: {err}"),
        })?;

    validate_contract(&module, expected_kind)?;

    Ok(sha256_bytes(source.as_bytes()))
}

fn validate_ast_bounds(module: &naga::Module) -> Result<(), PluginError> {
    if module.types.len() > MAX_WGSL_AST_TYPES {
        return Err(PluginError::InvalidShader {
            reason: format!(
                "WGSL shader type count ({}) exceeds limit ({MAX_WGSL_AST_TYPES})",
                module.types.len()
            ),
        });
    }
    if module.constants.len() > MAX_WGSL_AST_CONSTANTS {
        return Err(PluginError::InvalidShader {
            reason: format!(
                "WGSL shader constant count ({}) exceeds limit ({MAX_WGSL_AST_CONSTANTS})",
                module.constants.len()
            ),
        });
    }
    if !module.overrides.is_empty() {
        return Err(PluginError::InvalidShader {
            reason: "WGSL pipeline-overridable constants (`override`) are not allowed in runtime shaders".to_string(),
        });
    }
    if module.global_variables.len() > MAX_WGSL_AST_GLOBALS {
        return Err(PluginError::InvalidShader {
            reason: format!(
                "WGSL shader global variable count ({}) exceeds limit ({MAX_WGSL_AST_GLOBALS})",
                module.global_variables.len()
            ),
        });
    }
    if module.functions.len() > MAX_WGSL_AST_FUNCTIONS {
        return Err(PluginError::InvalidShader {
            reason: format!(
                "WGSL shader helper function count ({}) exceeds limit ({MAX_WGSL_AST_FUNCTIONS})",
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
        return Err(PluginError::InvalidShader {
            reason: format!(
                "WGSL shader expression count ({total_expressions}) exceeds limit ({MAX_WGSL_AST_EXPRESSIONS})"
            ),
        });
    }
    if total_statements > MAX_WGSL_AST_STATEMENTS {
        return Err(PluginError::InvalidShader {
            reason: format!(
                "WGSL shader statement count ({total_statements}) exceeds limit ({MAX_WGSL_AST_STATEMENTS})"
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

fn validate_contract(module: &naga::Module, expected_kind: ShaderKind) -> Result<(), PluginError> {
    if module.entry_points.len() != 1 {
        return Err(PluginError::InvalidShader {
            reason: format!(
                "runtime WGSL shader must define exactly 1 fragment entry point (found {})",
                module.entry_points.len()
            ),
        });
    }

    let Some(ep) = module.entry_points.first() else {
        return Err(PluginError::InvalidShader {
            reason: "runtime WGSL shader is missing required fragment entry point".to_string(),
        });
    };

    if ep.stage != naga::ShaderStage::Fragment {
        return Err(PluginError::InvalidShader {
            reason: format!(
                "runtime WGSL shader entry point `{}` must be a `@fragment` stage",
                ep.name
            ),
        });
    }

    let required_ep = expected_kind.entry_point();
    if ep.name != required_ep {
        return Err(PluginError::InvalidShader {
            reason: format!(
                "runtime WGSL shader entry point mismatch: expected `{required_ep}`, found `{}`",
                ep.name
            ),
        });
    }

    // Validate entry-point inputs: only `@location(0) vec2<f32>` and optional `@builtin(position) vec4<f32>`.
    let mut saw_uv_location_0 = false;
    for arg in &ep.function.arguments {
        validate_entry_input_binding(module, arg.ty, arg.binding.as_ref(), &mut saw_uv_location_0)?;
    }
    if !saw_uv_location_0 {
        return Err(PluginError::InvalidShader {
            reason: "fragment entry point must accept `@location(0) uv: vec2<f32>`".to_string(),
        });
    }

    // Validate entry-point output: must return `@location(0) vec4<f32>`.
    let Some(result) = ep.function.result.as_ref() else {
        return Err(PluginError::InvalidShader {
            reason: "fragment entry point must return `@location(0) vec4<f32>`".to_string(),
        });
    };
    validate_fragment_output(module, result.ty, result.binding.as_ref())?;

    // Validate global variables & bind-group contract.
    let gctx = module.to_ctx();
    let mut seen_bindings: BTreeSet<(u32, u32)> = BTreeSet::new();
    for (_, gv) in module.global_variables.iter() {
        match gv.space {
            naga::AddressSpace::Private => {
                if gv.binding.is_some() {
                    return Err(PluginError::InvalidShader {
                        reason: "private global variable cannot declare a resource binding"
                            .to_string(),
                    });
                }
                continue;
            }
            naga::AddressSpace::Uniform | naga::AddressSpace::Handle => {}
            other => {
                return Err(PluginError::InvalidShader {
                    reason: format!(
                        "forbidden WGSL global address space `{other:?}` in runtime shader"
                    ),
                });
            }
        }

        let Some(rb) = gv.binding else {
            return Err(PluginError::InvalidShader {
                reason: "uniform/handle global variable must declare `@group` and `@binding`"
                    .to_string(),
            });
        };
        let key = (rb.group, rb.binding);
        if !seen_bindings.insert(key) {
            return Err(PluginError::InvalidShader {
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
                    return Err(PluginError::InvalidShader {
                        reason: "`@group(0) @binding(0)` must be `var<uniform>`".to_string(),
                    });
                }
                let Some(byte_size) = ty.inner.try_size(gctx) else {
                    return Err(PluginError::InvalidShader {
                        reason: "`@group(0) @binding(0)` uniform type must be statically sized"
                            .to_string(),
                    });
                };
                if byte_size == 0 || byte_size > SHADER_EFFECT_UNIFORM_BYTES {
                    return Err(PluginError::InvalidShader {
                        reason: format!(
                            "`@group(0) @binding(0)` uniform size ({byte_size} bytes) must be within 1..={SHADER_EFFECT_UNIFORM_BYTES} bytes"
                        ),
                    });
                }
            }
            (ShaderKind::Filter, 1, 0) | (ShaderKind::Transition, 1, 0 | 1) => {
                if gv.space != naga::AddressSpace::Handle || !is_sampled_2d_f32_texture(&ty.inner) {
                    return Err(PluginError::InvalidShader {
                        reason: format!(
                            "`@group({}) @binding({})` must be `texture_2d<f32>`",
                            rb.group, rb.binding
                        ),
                    });
                }
            }
            (ShaderKind::Filter, 1, 1) | (ShaderKind::Transition, 1, 2) => {
                if gv.space != naga::AddressSpace::Handle || !is_filtering_sampler(&ty.inner) {
                    return Err(PluginError::InvalidShader {
                        reason: format!(
                            "`@group({}) @binding({})` must be `sampler`",
                            rb.group, rb.binding
                        ),
                    });
                }
            }
            _ => {
                return Err(PluginError::InvalidShader {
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
            return Err(PluginError::InvalidShader {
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
) -> Result<(), PluginError> {
    let ty = &module.types[ty_handle];
    if let naga::TypeInner::Struct { members, .. } = &ty.inner {
        if binding.is_some() {
            return Err(PluginError::InvalidShader {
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
) -> Result<(), PluginError> {
    let ty = &module.types[ty_handle];
    match binding {
        Some(naga::Binding::Location { location: 0, .. }) => {
            if !is_vec_f32(&ty.inner, naga::VectorSize::Bi) {
                return Err(PluginError::InvalidShader {
                    reason: "`@location(0)` fragment input must have type `vec2<f32>`".to_string(),
                });
            }
            *saw_uv_location_0 = true;
            Ok(())
        }
        Some(naga::Binding::BuiltIn(naga::BuiltIn::Position { .. })) => {
            if !is_vec_f32(&ty.inner, naga::VectorSize::Quad) {
                return Err(PluginError::InvalidShader {
                    reason: "`@builtin(position)` fragment input must have type `vec4<f32>`"
                        .to_string(),
                });
            }
            Ok(())
        }
        other => Err(PluginError::InvalidShader {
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
) -> Result<(), PluginError> {
    let ty = &module.types[ty_handle];
    match binding {
        Some(naga::Binding::Location { location: 0, .. })
            if is_vec_f32(&ty.inner, naga::VectorSize::Quad) =>
        {
            Ok(())
        }
        _ => Err(PluginError::InvalidShader {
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
