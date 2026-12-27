pub const fn default_true() -> bool {
    true
}

pub fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_default() {
        assert!(is_default(&0));
        assert!(is_default(&String::new()));
        assert!(is_default(&Option::<i32>::None));
        assert!(!is_default(&1));
        assert!(!is_default(&String::from("not default")));
        assert!(!is_default(&Some(0)));
    }
}
