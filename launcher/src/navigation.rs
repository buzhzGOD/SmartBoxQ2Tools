#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    Favorites,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Up,
    Down,
}

pub(crate) fn move_section(
    current: Section,
    direction: Direction,
    has_favorites: bool,
    has_apps: bool,
) -> Section {
    match (current, direction) {
        (Section::Favorites, Direction::Down) if has_apps => Section::All,
        (Section::All, Direction::Up) if has_favorites => Section::Favorites,
        _ => current,
    }
}

#[cfg(test)]
mod tests {
    use super::{move_section, Direction, Section};

    #[test]
    fn down_moves_from_favorites_to_all() {
        assert_eq!(
            move_section(Section::Favorites, Direction::Down, true, true),
            Section::All
        );
    }

    #[test]
    fn up_moves_from_all_to_favorites_when_favorites_exist() {
        assert_eq!(
            move_section(Section::All, Direction::Up, true, true),
            Section::Favorites
        );
    }

    #[test]
    fn up_stays_in_all_when_favorites_are_empty() {
        assert_eq!(
            move_section(Section::All, Direction::Up, false, true),
            Section::All
        );
    }
}
