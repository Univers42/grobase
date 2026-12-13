use serde::{Deserialize, Serialize};

// Stable ids: append new families, never renumber existing ones.
// Serde requires the catch-all variant last, even though its id is zero.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Text = 1,
    Integer = 2,
    Float = 3,
    Decimal = 4,
    Money = 5,
    Boolean = 6,
    Date = 7,
    Time = 8,
    Datetime = 9,
    DatetimeTz = 10,
    Year = 11,
    Interval = 12,
    Json = 13,
    Xml = 14,
    Uuid = 15,
    Objectid = 16,
    Enum = 17,
    Set = 18,
    Array = 19,
    Binary = 20,
    Bits = 21,
    Geometry = 22,
    Network = 23,
    Range = 24,
    TextSearch = 25,
    Vector = 26,
    Composite = 27,
    Collection = 28,
    #[default]
    #[serde(other)]
    Unknown = 0,
}

impl Family {
    pub const ALL: [Family; 29] = [
        Self::Unknown,
        Self::Text,
        Self::Integer,
        Self::Float,
        Self::Decimal,
        Self::Money,
        Self::Boolean,
        Self::Date,
        Self::Time,
        Self::Datetime,
        Self::DatetimeTz,
        Self::Year,
        Self::Interval,
        Self::Json,
        Self::Xml,
        Self::Uuid,
        Self::Objectid,
        Self::Enum,
        Self::Set,
        Self::Array,
        Self::Binary,
        Self::Bits,
        Self::Geometry,
        Self::Network,
        Self::Range,
        Self::TextSearch,
        Self::Vector,
        Self::Composite,
        Self::Collection,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Text => "text",
            Self::Integer => "integer",
            Self::Float => "float",
            Self::Decimal => "decimal",
            Self::Money => "money",
            Self::Boolean => "boolean",
            Self::Date => "date",
            Self::Time => "time",
            Self::Datetime => "datetime",
            Self::DatetimeTz => "datetime_tz",
            Self::Year => "year",
            Self::Interval => "interval",
            Self::Json => "json",
            Self::Xml => "xml",
            Self::Uuid => "uuid",
            Self::Objectid => "objectid",
            Self::Enum => "enum",
            Self::Set => "set",
            Self::Array => "array",
            Self::Binary => "binary",
            Self::Bits => "bits",
            Self::Geometry => "geometry",
            Self::Network => "network",
            Self::Range => "range",
            Self::TextSearch => "text_search",
            Self::Vector => "vector",
            Self::Composite => "composite",
            Self::Collection => "collection",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.as_str() == name)
    }

    pub const fn class(self) -> u32 {
        use Family::*;
        match self {
            Unknown => 0,
            Integer | Float | Decimal | Money => class::NUMERIC,
            Text => class::TEXTUAL,
            Date | Time | Datetime | DatetimeTz | Year | Interval => class::TEMPORAL,
            Boolean => class::LOGICAL,
            Binary | Bits => class::BINARY,
            Uuid | Objectid => class::IDENTITY,
            Json | Xml | Array | Composite | Range | Collection => class::STRUCTURED,
            Enum | Set => class::CHOICE,
            Geometry => class::SPATIAL,
            Network => class::NETWORK,
            TextSearch => class::SEARCH,
            Vector => class::VECTOR,
        }
    }
}

pub mod class {
    pub const NUMERIC: u32 = 1 << 6;
    pub const TEXTUAL: u32 = 1 << 7;
    pub const TEMPORAL: u32 = 1 << 8;
    pub const LOGICAL: u32 = 1 << 9;
    pub const BINARY: u32 = 1 << 10;
    pub const IDENTITY: u32 = 1 << 11;
    pub const STRUCTURED: u32 = 1 << 12;
    pub const CHOICE: u32 = 1 << 13;
    pub const SPATIAL: u32 = 1 << 14;
    pub const NETWORK: u32 = 1 << 15;
    pub const SEARCH: u32 = 1 << 16;
    pub const VECTOR: u32 = 1 << 17;
}

pub mod modifier {
    pub const UNSIGNED: u32 = 1 << 18;
    pub const FIXED_LENGTH: u32 = 1 << 19;
    pub const LARGE: u32 = 1 << 20;
    pub const NATIONAL: u32 = 1 << 21;
    pub const WITH_TIME_ZONE: u32 = 1 << 22;
    pub const APPROXIMATE: u32 = 1 << 23;

    pub const NAMES: [(&str, u32); 6] = [
        ("unsigned", UNSIGNED),
        ("fixed_length", FIXED_LENGTH),
        ("large", LARGE),
        ("national", NATIONAL),
        ("with_time_zone", WITH_TIME_ZONE),
        ("approximate", APPROXIMATE),
    ];

    pub fn from_name(name: &str) -> Option<u32> {
        NAMES
            .into_iter()
            .find(|&(key, _)| key == name)
            .map(|(_, bit)| bit)
    }
}

const FAMILY_MASK: u32 = 0x3f;
const MODIFIER_MASK: u32 = 0x3f << 18;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TypeBits(u32);

impl TypeBits {
    pub const fn new(family: Family, modifiers: u32) -> Self {
        Self(family as u32 | family.class() | (modifiers & MODIFIER_MASK))
    }

    pub const fn family(self) -> Family {
        let id = (self.0 & FAMILY_MASK) as usize;
        if id < Family::ALL.len() {
            Family::ALL[id]
        } else {
            Family::Unknown
        }
    }

    pub const fn is(self, mask: u32) -> bool {
        self.0 & mask != 0
    }

    pub const fn modifiers(self) -> u32 {
        self.0 & MODIFIER_MASK
    }

    pub fn modifier_names(self) -> impl Iterator<Item = &'static str> {
        modifier::NAMES
            .into_iter()
            .filter_map(move |(name, bit)| self.is(bit).then_some(name))
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout() {
        for (id, family) in Family::ALL.into_iter().enumerate() {
            assert_eq!(family as usize, id);
            assert_eq!(Family::from_name(family.as_str()), Some(family));
            assert_eq!(serde_json::to_value(family).unwrap(), family.as_str());
            let bits = TypeBits::new(family, u32::MAX);
            assert_eq!(bits.family(), family);
            assert_eq!(bits.raw(), id as u32 | family.class() | MODIFIER_MASK);
            assert_eq!(family.class().count_ones(), u32::from(id != 0));
            assert_eq!(family.class() & (FAMILY_MASK | MODIFIER_MASK), 0);
        }
        assert_eq!(TypeBits(63).family(), Family::Unknown);
        let bits = TypeBits::new(Family::Integer, modifier::UNSIGNED);
        assert!(bits.is(class::NUMERIC));
        assert_eq!(bits.modifiers(), modifier::UNSIGNED);
        assert_eq!(bits.modifier_names().collect::<Vec<_>>(), ["unsigned"]);
        for (name, bit) in modifier::NAMES {
            assert_eq!(modifier::from_name(name), Some(bit));
        }
    }

    #[test]
    fn wire_names() {
        assert_eq!(
            serde_json::to_string(&Family::DatetimeTz).unwrap(),
            r#""datetime_tz""#
        );
        assert_eq!(
            serde_json::from_str::<Family>(r#""no_such_family""#).unwrap(),
            Family::Unknown
        );
    }
}
