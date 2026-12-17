//! Type definitions and utilities

pub(crate) mod bignum;
pub(crate) mod c99;
pub mod expr;
pub(crate) mod expr_check;
pub mod expr_funcs;
pub mod expr_ops;

pub use expr::eval_expr;

macro_rules! ref_methods {
    ($( $(#[$meta:meta])* $vis:vis fn $name:ident($s:ident $(, $arg:ident: $ty:ty)*) -> $ret:ty { $($body:tt)* } )*) => {
        $(
            $(#[$meta])*
            $vis fn $name(&self $(, $arg: $ty)*) -> $ret {
                let $s = self;
                $($body)*
            }
        )*
    };
}

macro_rules! mut_methods {
    ($( $(#[$meta:meta])* $vis:vis fn $name:ident($s:ident $(, $arg:ident: $ty:ty)*) -> $ret:ty { $($body:tt)* } )*) => {
        $(
            $(#[$meta])*
            $vis fn $name(&mut self $(, $arg: $ty)*) -> $ret {
                let $s = self;
                $($body)*
            }
        )*
    };
}

pub(crate) use mut_methods;
pub(crate) use ref_methods;

macro_rules! fn_rows {
    ($( $(#[$meta:meta])* $vis:vis fn $name:ident($($params:tt)*) -> $ret:ty { $($body:tt)* } )*) => {
        $(
            $(#[$meta])*
            $vis fn $name($($params)*) -> $ret {
                $($body)*
            }
        )*
    };
}

pub(crate) use fn_rows;

macro_rules! plain_fns {
    ($( $(#[$meta:meta])* $vis:vis fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty { $($body:tt)* } )*) => {
        $(
            $(#[$meta])*
            $vis fn $name($($arg: $ty),*) -> $ret {
                $($body)*
            }
        )*
    };
}
pub(crate) use plain_fns;
