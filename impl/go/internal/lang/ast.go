package lang

import (
	"encoding/json"
	"fmt"
)

// Diag is a compile-time diagnostic. Codes are documented in docs/errors.md.
type Diag struct {
	Code string `json:"code"`
	File string `json:"file"`
	Pos  Pos    `json:"-"`
	Def  string `json:"def,omitempty"`
	Msg  string `json:"message"`
	Fix  string `json:"fix,omitempty"`
}

func (d *Diag) Error() string {
	s := fmt.Sprintf("%s:%d:%d: error[%s]: %s", d.File, d.Pos.Line, d.Pos.Col, d.Code, d.Msg)
	switch {
	case d.Pos.Line == 0 && d.File != "":
		s = fmt.Sprintf("%s: error[%s]: %s", d.File, d.Code, d.Msg)
	case d.Pos.Line == 0:
		s = fmt.Sprintf("error[%s]: %s", d.Code, d.Msg)
	}
	if d.Def != "" {
		s += fmt.Sprintf(" (in %s)", d.Def)
	}
	if d.Fix != "" {
		s += "\n  fix: " + d.Fix
	}
	return s
}

func (d *Diag) JSON() string {
	m := map[string]any{"kind": "diagnostic", "code": d.Code, "file": d.File, "message": d.Msg}
	if d.Pos.Line > 0 {
		m["span"] = map[string]int{"line": d.Pos.Line, "col": d.Pos.Col}
	}
	if d.Def != "" {
		m["def"] = d.Def
	}
	if d.Fix != "" {
		m["fix"] = d.Fix
	}
	b, _ := json.Marshal(m)
	return string(b)
}

// ---- Types ----

type TypeExpr struct {
	Name string      // "Int", "List", "T", "Fn"
	Args []*TypeExpr // generic arguments; for Fn, params then return
	Pos  Pos
}

func (t *TypeExpr) String() string {
	if t == nil {
		return "?"
	}
	if len(t.Args) == 0 {
		return t.Name
	}
	s := t.Name + "["
	for i, a := range t.Args {
		if i > 0 {
			s += ", "
		}
		s += a.String()
	}
	return s + "]"
}

// ---- Expressions ----

type Expr interface{ P() Pos }

type (
	IntLit struct {
		Pos Pos
		V   int64
	}
	FloatLit struct {
		Pos Pos
		V   float64
	}
	TextLit struct {
		Pos Pos
		V   string
	}
	BoolLit struct {
		Pos Pos
		V   bool
	}
	Ident struct {
		Pos  Pos
		Name string
	}
	ListLit struct {
		Pos   Pos
		Elems []Expr
	}
	// RecordLit is Type { field: expr, ... }.
	RecordLit struct {
		Pos    Pos
		Type   string
		Fields []FieldInit
	}
	// Call covers f(a), a.f(b) (Method=true, receiver is Args[0]) and Ctor(a).
	Call struct {
		Pos    Pos
		Fn     Expr
		Args   []Expr
		Method bool
	}
	Field struct {
		Pos  Pos
		X    Expr
		Name string
	}
	Index struct {
		Pos    Pos
		X, Idx Expr
	}
	Unary struct {
		Pos Pos
		Op  string
		X   Expr
	}
	Binary struct {
		Pos  Pos
		Op   string
		L, R Expr
	}
	Range struct {
		Pos       Pos
		Lo, Hi    Expr
		Inclusive bool
	}
	If struct {
		Pos   Pos
		Conds []Expr
		Thens []*Block
		Else  *Block
	}
	Match struct {
		Pos   Pos
		Scrut Expr
		Arms  []*Arm
	}
	BlockExpr struct {
		Pos Pos
		B   *Block
	}
	For struct {
		Pos  Pos
		Pats []Pattern // one (`for x`) or two (`for i, x` / `for k, v`)
		Iter Expr
		Body *Block
	}
	While struct {
		Pos  Pos
		Cond Expr
		Body *Block
	}
	Lambda struct {
		Pos    Pos
		Params []Param
		Body   Expr
	}
	With struct {
		Pos    Pos
		X      Expr
		Fields []FieldInit
	}
	Try struct {
		Pos Pos
		X   Expr
	}
	Return struct {
		Pos Pos
		X   Expr
	}
	Break    struct{ Pos Pos }
	Continue struct{ Pos Pos }
)

type FieldInit struct {
	Name string
	X    Expr
	Pos  Pos
}

type Arm struct {
	Pat   Pattern
	Guard Expr
	Body  Expr
	Pos   Pos
}

func (e *IntLit) P() Pos    { return e.Pos }
func (e *FloatLit) P() Pos  { return e.Pos }
func (e *TextLit) P() Pos   { return e.Pos }
func (e *BoolLit) P() Pos   { return e.Pos }
func (e *Ident) P() Pos     { return e.Pos }
func (e *ListLit) P() Pos   { return e.Pos }
func (e *RecordLit) P() Pos { return e.Pos }
func (e *Call) P() Pos      { return e.Pos }
func (e *Field) P() Pos     { return e.Pos }
func (e *Index) P() Pos     { return e.Pos }
func (e *Unary) P() Pos     { return e.Pos }
func (e *Binary) P() Pos    { return e.Pos }
func (e *Range) P() Pos     { return e.Pos }
func (e *If) P() Pos        { return e.Pos }
func (e *Match) P() Pos     { return e.Pos }
func (e *BlockExpr) P() Pos { return e.Pos }
func (e *For) P() Pos       { return e.Pos }
func (e *While) P() Pos     { return e.Pos }
func (e *Lambda) P() Pos    { return e.Pos }
func (e *With) P() Pos      { return e.Pos }
func (e *Try) P() Pos       { return e.Pos }
func (e *Return) P() Pos    { return e.Pos }
func (e *Break) P() Pos     { return e.Pos }
func (e *Continue) P() Pos  { return e.Pos }

// ---- Patterns ----

type Pattern interface{ P() Pos }

type (
	PWild struct{ Pos Pos }
	PBind struct {
		Pos  Pos
		Name string
	}
	PLit struct {
		Pos Pos
		X   Expr
	} // IntLit, TextLit, BoolLit, negative IntLit
	PCtor struct {
		Pos  Pos
		Name string
		Args []Pattern
	}
	// PText is `"lit" ++ name ++ "lit"...`: text literals and names (or `_`) joined by `++`, with at
	// least one name and no two names side by side. Parts are *PLit (TextLit), *PBind or *PWild.
	PText struct {
		Pos   Pos
		Parts []Pattern
	}
)

func (p *PWild) P() Pos { return p.Pos }
func (p *PBind) P() Pos { return p.Pos }
func (p *PLit) P() Pos  { return p.Pos }
func (p *PCtor) P() Pos { return p.Pos }
func (p *PText) P() Pos { return p.Pos }

// ---- Statements ----

type Stmt interface{ P() Pos }

type (
	LetStmt struct {
		Pos     Pos
		Pat     Pattern
		Type    *TypeExpr
		X       Expr
		Mutable bool
	}
	AssignStmt struct {
		Pos    Pos
		Target Expr // Ident or Index chain rooted at an Ident
		X      Expr
		Op     string // "=", or the binary operator of a compound assignment ("+" for `+=`)
	}
	ExprStmt struct {
		Pos Pos
		X   Expr
	}
)

func (s *LetStmt) P() Pos    { return s.Pos }
func (s *AssignStmt) P() Pos { return s.Pos }
func (s *ExprStmt) P() Pos   { return s.Pos }

type Block struct {
	Pos   Pos
	Stmts []Stmt
}

// ---- Top level ----

type Param struct {
	Name string
	Type *TypeExpr
	Pos  Pos
}

type Def struct {
	Pos      Pos // the `def` keyword
	NamePos  Pos
	BodyPos  Pos // the `body` keyword
	EndPos   Pos // the name after `end`
	Name     string
	TParams  []string
	TBounds  []TBound // constraints on TParams, in source order: `[T: Num]`
	Params   []Param
	Ret      *TypeExpr
	Effects  []string
	EffPos   []Pos
	Requires []Expr
	Ensures  []Expr
	Why      string
	Tests    []string
	TestPos  []Pos
	Body     *Block
	Private  bool
}

// TBound is one constraint on a def's type parameter, `T: Num`.
type TBound struct {
	Param string
	Name  string
	Pos   Pos // the constraint's name
}

type CtorDecl struct {
	Name   string
	Fields []Param // names may be empty for positional fields
	Pos    Pos
}

type TypeDecl struct {
	Pos     Pos // the `type` keyword
	NamePos Pos
	EndPos  Pos // the name after `end`
	Name    string
	TParams []string
	IsUnion bool
	Fields  []Param    // record
	Ctors   []CtorDecl // union
}

type ConstDecl struct {
	Pos     Pos // the `const` keyword
	NamePos Pos
	Name    string
	Type    *TypeExpr
	X       Expr
}

type TestDecl struct {
	Pos     Pos // the `test` keyword
	NamePos Pos
	EndPos  Pos // the name after `end`
	Name    string
	Body    *Block
}

type Module struct {
	File      string
	Namespace string
	Defs      []*Def
	Types     []*TypeDecl
	Consts    []*ConstDecl
	Tests     []*TestDecl
}
