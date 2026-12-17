//! 解析产物：解析、索引与渲染共用的数据模型

/// 目标形态：库走公开面，二进制没有对外可见性，按 rustdoc 语义全量记录
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnitKind {
    Lib,
    Bin,
}

/// 条目种类；顺序决定渲染分组
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind {
    Struct,
    Enum,
    Union,
    Trait,
    TypeAlias,
    Fn,
    Const,
    Static,
    Macro,
}

impl Kind {
    pub fn rank(self) -> u8 {
        match self {
            Kind::Struct => 0,
            Kind::Enum => 1,
            Kind::Union => 2,
            Kind::Trait => 3,
            Kind::TypeAlias => 4,
            Kind::Fn => 5,
            Kind::Const => 6,
            Kind::Static => 7,
            Kind::Macro => 8,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MethodDoc {
    pub signature: String,
    pub doc: String,
    pub public: bool,
}

#[derive(Clone, Debug)]
pub struct ConstDoc {
    pub signature: String,
    pub doc: String,
    pub public: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ImplDoc {
    /// `impl` 的目标类型名，用于挂到类型条目上
    pub target: Option<String>,
    pub trait_name: Option<String>,
    pub header: String,
    pub doc: String,
    /// crate 内相对路径，如 `src/message.rs`
    pub source: String,
    pub consts: Vec<ConstDoc>,
    pub methods: Vec<MethodDoc>,
}

#[derive(Clone, Debug)]
pub struct ItemDoc {
    pub kind: Kind,
    pub name: String,
    pub signature: String,
    /// 库的公开面签名：私有字段折叠成 `/* private fields */`；没有私有字段时为 None
    pub surface_signature: Option<String>,
    pub doc: String,
    /// 条目自身可见性；所在模块链另行判断
    pub public: bool,
    /// crate 内相对路径，如 `src/message.rs`
    pub source: String,
    /// trait 的关联项；其他种类为空
    pub methods: Vec<MethodDoc>,
    pub impls: Vec<ImplDoc>,
}

#[derive(Clone, Debug)]
pub struct Reexport {
    /// 源码里的路径段，含 `crate` / `self` / `super`
    pub segments: Vec<String>,
    /// 本地名字：别名或末段
    pub name: String,
    pub glob: bool,
}

impl Reexport {
    pub fn target(&self) -> String {
        self.segments.join("::")
    }
}

#[derive(Clone, Debug)]
pub struct ModuleDoc {
    pub path: Vec<String>,
    pub name: String,
    pub doc: String,
    /// 源码文件相对路径，如 `src/input/keys.rs`
    pub source: String,
    /// 模块链上的可见性：父模块公开且自己 `pub`
    pub public: bool,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub items: Vec<ItemDoc>,
    pub reexports: Vec<Reexport>,
    /// 未能挂到类型上的 impl
    pub impls: Vec<ImplDoc>,
}

#[derive(Clone, Debug)]
pub struct UnitDoc {
    pub name: String,
    pub doc: String,
    pub modules: Vec<ModuleDoc>,
    pub warnings: Vec<String>,
}
