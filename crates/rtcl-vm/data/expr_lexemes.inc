lx_kinds! {
    // Leaves
    Number => Leaf(0);
    Quoted => Leaf(0);
    Braced => Leaf(0);
    Script => Leaf(0);
    Variable => Leaf(0);
    BoolLit => Leaf(0);
    // Unary
    UnaryPlus => Unary(P_UNARY);
    UnaryMinus => Unary(P_UNARY);
    Not => Unary(P_UNARY);
    BitNot => Unary(P_UNARY);
    Function => Unary(P_UNARY);
    OpenParen => Unary(P_OPEN_PAREN);
    // Binary
    Plus => Binary(P_ADD);
    Minus => Binary(P_ADD);
    Mult => Binary(P_MULT);
    Div => Binary(P_MULT);
    Mod => Binary(P_MULT);
    Less => Binary(P_COMPARE);
    Greater => Binary(P_COMPARE);
    Leq => Binary(P_COMPARE);
    Geq => Binary(P_COMPARE);
    Equal => Binary(P_EQUAL);
    Neq => Binary(P_EQUAL);
    BitAnd => Binary(P_BIT_AND);
    BitXor => Binary(P_BIT_XOR);
    BitOr => Binary(P_BIT_OR);
    And => Binary(P_AND);
    Or => Binary(P_OR);
    Streq => Binary(P_EQUAL);
    Strneq => Binary(P_EQUAL);
    StrLt => Binary(P_COMPARE);
    StrGt => Binary(P_COMPARE);
    StrLe => Binary(P_COMPARE);
    StrGe => Binary(P_COMPARE);
    In => Binary(P_EQUAL);
    Ni => Binary(P_EQUAL);
    LeftShift => Binary(P_SHIFT);
    RightShift => Binary(P_SHIFT);
    // rtcl extensions (not in tclsh 8.6): glob/regexp match.  rotates
    // (`<<<`/`>>>`) 已移除对齐 tclsh 词法（bn13）。
    GlobMatch => Binary(P_EQUAL);
    ReMatch => Binary(P_EQUAL);
    Expon => Binary(P_EXPON);
    Comma => Binary(P_COMMA);
    Question => Binary(P_CONDITIONAL);
    Colon => Binary(P_CONDITIONAL);
    CloseParen => Binary(P_CLOSE_PAREN);
    End => Binary(P_END);
    // Uncategorized
    Bareword => Binary(0);
    Invalid => Binary(0);
    Incomplete => Binary(0);
    Start => Unary(P_START);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cat {
    Leaf,
    Unary,
    Binary,
}

// Precedences (enum Precedence, low → high).
const P_END: u8 = 1;
const P_START: u8 = 2;
const P_CLOSE_PAREN: u8 = 3;
const P_OPEN_PAREN: u8 = 4;
const P_COMMA: u8 = 5;
const P_CONDITIONAL: u8 = 6;
const P_OR: u8 = 7;
const P_AND: u8 = 8;
const P_BIT_OR: u8 = 9;
const P_BIT_XOR: u8 = 10;
const P_BIT_AND: u8 = 11;
const P_EQUAL: u8 = 12;
const P_COMPARE: u8 = 13;
const P_SHIFT: u8 = 14;
const P_ADD: u8 = 15;
const P_MULT: u8 = 16;
const P_EXPON: u8 = 17;
const P_UNARY: u8 = 18;

