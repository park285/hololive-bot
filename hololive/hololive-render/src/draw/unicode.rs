use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};

fn category(c: char) -> GeneralCategory {
    CodePointMapData::<GeneralCategory>::new().get(c)
}

pub fn is_symbol(c: char) -> bool {
    GeneralCategoryGroup::Symbol.contains(category(c))
}

pub fn is_letter(c: char) -> bool {
    GeneralCategoryGroup::Letter.contains(category(c))
}

pub fn is_dash_punctuation(c: char) -> bool {
    category(c) == GeneralCategory::DashPunctuation
}

pub fn is_format(c: char) -> bool {
    category(c) == GeneralCategory::Format
}

pub fn is_decimal_digit(c: char) -> bool {
    category(c) == GeneralCategory::DecimalNumber
}
