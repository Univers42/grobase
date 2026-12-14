/// SQL Server 2022 CU20 sys.types probe. XML (241) read successfully live through the allow-list.
/// name|system_type_id|user_type_id|is_assembly_type
/// image|34|34|0          text|35|35|0            uniqueidentifier|36|36|0
/// date|40|40|0           time|41|41|0            datetime2|42|42|0
/// datetimeoffset|43|43|0 tinyint|48|48|0         smallint|52|52|0
/// int|56|56|0            smalldatetime|58|58|0   real|59|59|0
/// money|60|60|0          datetime|61|61|0        float|62|62|0
/// sql_variant|98|98|0    ntext|99|99|0           bit|104|104|0
/// decimal|106|106|0      numeric|108|108|0       smallmoney|122|122|0
/// bigint|127|127|0       varbinary|165|165|0     varchar|167|167|0
/// binary|173|173|0       char|175|175|0          timestamp|189|189|0
/// nvarchar|231|231|0     sysname|231|256|0       nchar|239|239|0
/// hierarchyid|240|128|1  geometry|240|129|1      geography|240|130|1
/// xml|241|241|0
const ALLOW: &[u8] = &[
    34, 35, 36, 40, 41, 42, 43, 48, 52, 56, 58, 59, 60, 61, 62, 99, 104, 106, 108, 122, 127, 165,
    167, 173, 175, 189, 231, 239, 241,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Plain,
    HierarchyPath,
    SpatialText,
    Excluded,
}

#[derive(Clone)]
pub(super) struct Column {
    pub name: String,
    pub class: Class,
    pub native: String,
}

pub(super) fn classify(user: i32, system: u8, assembly: bool) -> Class {
    match (assembly, user) {
        (true, 128) => Class::HierarchyPath,
        (true, 129 | 130) => Class::SpatialText,
        (false, _) if ALLOW.contains(&system) => Class::Plain,
        _ => Class::Excluded,
    }
}
