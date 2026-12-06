#[cfg(test)]
mod tests;

#[macro_export]
macro_rules! activity {
    ($kind:expr, $summary:expr $(, $key:ident = $value:expr)* $(,)?) => {
        ::tracing::info!(
            "type" = $kind,
            summary = $summary,
            $(details.$key = $value,)*
            "activity"
        )
    };
}
