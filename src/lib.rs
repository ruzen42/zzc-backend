use std::ffi::CStr;
use std::os::raw::c_char;
use std::path::Path;

use inkwell::context::Context;
use inkwell::values::BasicValueEnum;
use inkwell::values::FunctionValue;
use inkwell::types::BasicTypeEnum;

use serde::Deserialize;
use thiserror::Error;

#[derive(Debug, Deserialize)]
pub struct Program {
    pub name: String,
    pub decls: Vec<Decl>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind")]
pub enum Decl {
    FunDecl { name: String, args: Vec<(String, Type)>, ret: Type, body: Expr },
    RecordDecl { name: String, fields: Vec<Field> },
    EnumDecl { name: String, variants: Vec<String> },
}

#[derive(Debug, Deserialize)]
pub struct Field {
    pub name: String,
    pub ty: Type,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "tag")]
pub enum Type {
    #[serde(rename = "TyNum")]
    TyNum,
    #[serde(rename = "TyLogic")]
    TyLogic,
    #[serde(rename = "TyText")]
    TyText,
    #[serde(rename = "TyAction")]
    TyAction(Option<Box<Type>>),
    #[serde(rename = "TyCustom")]
    TyCustom(String),
    #[serde(rename = "TyFun")]
    TyFun { args: Vec<Type>, ret: Box<Type> },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "tag")]
pub enum Expr {
    #[serde(rename = "EVar")]
    EVar { name: String },
    #[serde(rename = "ENum")]
    ENum { value: i64 },
    #[serde(rename = "EStr")]
    EStr { value: String },
    #[serde(rename = "EBool")]
    EBool { value: bool },
    #[serde(rename = "EBinOp")]
    EBinOp { op: String, left: Box<Expr>, right: Box<Expr> },
    #[serde(rename = "EUnOp")]
    EUnOp { op: String, expr: Box<Expr> },
    #[serde(rename = "ECall")]
    ECall { name: String, args: Vec<Expr> },
    #[serde(rename = "EIf")]
    EIf { cond: Box<Expr>, then_: Box<Expr>, else_: Box<Expr> },
    #[serde(rename = "ELet")]
    ELet { name: String, expr: Box<Expr>, in_: Box<Expr> },
    #[serde(rename = "ELambda")]
    ELambda { args: Vec<(String, Type)>, body: Box<Expr> },
}

#[derive(Error, Debug)]
enum LLGenError {
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("LLVM error: {0}")]
    Llvm(String),
}

type LLGenResult<T> = Result<T, LLGenError>;

const OK: i32 = 0;
const ERR_BAD_ARGS: i32 = 1;
const ERR_JSON: i32 = 2;
const ERR_LLVM: i32 = 3;

/// Extern C API: compile JSON AST into .ll file path_out
#[no_mangle]
pub extern "C" fn compile_from_json(json_ast: *const c_char, path_out: *const c_char) -> i32 {
    if json_ast.is_null() || path_out.is_null() {
        return ERR_BAD_ARGS;
    }

    let c_json = unsafe { CStr::from_ptr(json_ast) };
    let c_path = unsafe { CStr::from_ptr(path_out) };

    let json_str = match c_json.to_str() {
        Ok(s) => s,
        Err(_) => return ERR_JSON,
    };
    let out_path = match c_path.to_str() {
        Ok(s) => s,
        Err(_) => return ERR_BAD_ARGS,
    };

    match run_compile(json_str, out_path) {
        Ok(_) => OK,
        Err(LLGenError::Json(_)) => ERR_JSON,
        Err(LLGenError::Llvm(_)) => ERR_LLVM,
    }
}

fn run_compile(json: &str, out_path: &str) -> LLGenResult<()> {
    let program: Program = serde_json::from_str(json)?;
    build_module_and_write(&program, out_path).map_err(|e| LLGenError::Llvm(e))
}

fn build_module_and_write(program: &Program, out_path: &str) -> Result<(), String> {
    let context = Context::create();
    let module = context.create_module(&program.name);
    let builder = context.create_builder();

    let i64_t = context.i64_type();
    let i1_t = context.bool_type();

    use std::collections::HashMap;
    let mut fn_map: HashMap<String, FunctionValue> = HashMap::new();

    for d in &program.decls {
        if let Decl::FunDecl { name, args, ret, .. } = d {
            let fn_ty = {
                let mut arg_types: Vec<BasicTypeEnum> = vec![];
                for (_a_name, a_ty) in args {
                    arg_types.push(map_type_to_llvm(&context, a_ty));
                }
                let ret_ty = map_type_to_llvm(&context, ret);
                ret_ty.fn_type(&arg_types.iter().map(|t| *t).collect::<Vec<_>>(), false)
            };
            let function = module.add_function(name, fn_ty, None);
            fn_map.insert(name.clone(), function);
        }
    }

    for d in &program.decls {
        if let Decl::FunDecl { name, args, ret: _ret, body } = d {
            let function = fn_map.get(name).unwrap();
            let entry = context.append_basic_block(*function, "entry");
            builder.position_at_end(entry);

            let mut locals: HashMap<String, BasicValueEnum> = HashMap::new();
            for (i, (arg_name, _arg_ty)) in args.iter().enumerate() {
                let a = function.get_nth_param(i as u32).unwrap();
                locals.insert(arg_name.clone(), a);
            }

            let val = gen_expr(&context, &builder, &mut fn_map, &mut locals, body);
            match val {
                Some(v) => { builder.build_return(Some(&v)); }
                None => { builder.build_return(Some(&i64_t.const_zero())); }
            }
        }
    }

    let path = Path::new(out_path);
    module.print_to_file(path).map_err(|e| format!("Failed to write .ll: {:?}", e))?;

    Ok(())
}

fn map_type_to_llvm<'ctx>(ctx: &'ctx Context, ty: &Type) -> BasicTypeEnum<'ctx> {
    match ty {
        Type::TyNum => ctx.i64_type().into(),
        Type::TyLogic => ctx.bool_type().into(),
        Type::TyText => ctx.i8_type().ptr_type(inkwell::AddressSpace::Generic).into(),
        _ => ctx.i8_type().ptr_type(inkwell::AddressSpace::Generic).into(),
    }
}

fn gen_expr<'ctx>(
    ctx: &'ctx Context,
    builder: &inkwell::builder::Builder<'ctx>,
    fn_map: &mut std::collections::HashMap<String, FunctionValue<'ctx>>,
    locals: &mut std::collections::HashMap<String, BasicValueEnum<'ctx>>,
    expr: &Expr,
) -> Option<BasicValueEnum<'ctx>> {
    let i64_t = ctx.i64_type();
    let i1_t = ctx.bool_type();

    match expr {
        Expr::ENum { value } => {
            let v = i64_t.const_int(*value as u64, true);
            Some(v.into())
        }
        Expr::EBool { value } => {
            let v = i1_t.const_int(if *value {1} else {0}, false);
            Some(v.into())
        }
        Expr::EVar { name } => locals.get(name).cloned(),
        Expr::EBinOp { op, left, right } => {
            let l = gen_expr(ctx, builder, fn_map, locals, left)?;
            let r = gen_expr(ctx, builder, fn_map, locals, right)?;
            match op.as_str() {
                "+" => {
                    let res = builder.build_int_add(l.into_int_value(), r.into_int_value(), "addtmp");
                    Some(res.into())
                }
                "-" => {
                    let res = builder.build_int_sub(l.into_int_value(), r.into_int_value(), "subtmp");
                    Some(res.into())
                }
                "*" => {
                    let res = builder.build_int_mul(l.into_int_value(), r.into_int_value(), "multmp");
                    Some(res.into())
                }
                "/" => {
                    let res = builder.build_int_signed_div(l.into_int_value(), r.into_int_value(), "divtmp");
                    Some(res.into())
                }
                "==" => {
                    let res = builder.build_int_compare(inkwell::IntPredicate::EQ, l.into_int_value(), r.into_int_value(), "eqtmp");
                    Some(res.into())
                }
                "<" => {
                    let res = builder.build_int_compare(inkwell::IntPredicate::SLT, l.into_int_value(), r.into_int_value(), "lttmp");
                    Some(res.into())
                }
                ">" => {
                    let res = builder.build_int_compare(inkwell::IntPredicate::SGT, l.into_int_value(), r.into_int_value(), "gttmp");
                    Some(res.into())
                }
                _ => None
            }
        }
        Expr::EIf { cond, then_, else_ } => {
            let parent = builder.get_insert_block().and_then(|b| b.get_parent()).unwrap();
            let then_bb = ctx.append_basic_block(parent, "then");
            let else_bb = ctx.append_basic_block(parent, "else");
            let cont_bb = ctx.append_basic_block(parent, "ifcont");

            let condv = gen_expr(ctx, builder, fn_map, locals, cond)?;
            builder.build_conditional_branch(condv.into_int_value(), then_bb, else_bb);

            builder.position_at_end(then_bb);
            let then_v = gen_expr(ctx, builder, fn_map, locals, then_);
            if then_v.is_some() { builder.build_unconditional_branch(cont_bb); }
            let then_bb_end = builder.get_insert_block().unwrap();

            builder.position_at_end(else_bb);
            let else_v = gen_expr(ctx, builder, fn_map, locals, else_);
            if else_v.is_some() { builder.build_unconditional_branch(cont_bb); }
            let else_bb_end = builder.get_insert_block().unwrap();

            builder.position_at_end(cont_bb);

            if let (Some(tv), Some(ev)) = (then_v, else_v) {
                if tv.is_int_value() && ev.is_int_value() {
                    let phi = builder.build_phi(i64_t, "iftmp");
                    phi.add_incoming(&[(&tv, then_bb_end), (&ev, else_bb_end)]);
                    return Some(phi.as_basic_value());
                }
            }
            None
        }
        Expr::ECall { name, args } => {
            let callee = match fn_map.get(name) {
                Some(f) => *f,
                None => return None,
            };
            let mut compiled_args = vec![];
            for a in args {
                if let Some(v) = gen_expr(ctx, builder, fn_map, locals, a) {
                    compiled_args.push(v);
                } else {
                    return None;
                }
            }
            let call_site = builder.build_call(callee, &compiled_args.iter().map(|v| *v).collect::<Vec<_>>(), "calltmp");
            if let Some(rv) = call_site.try_as_basic_value().left() {
                Some(rv)
            } else {
                None
            }
        }
        Expr::ELet { name, expr, in_ } => {
            if let Some(v) = gen_expr(ctx, builder, fn_map, locals, expr) {
                locals.insert(name.clone(), v);
                gen_expr(ctx, builder, fn_map, locals, in_)
            } else {
                None
            }
        }
        _ => None
    }
}
