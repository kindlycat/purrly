//! The users the signed-in account blocked. Twitch still sends their messages
//! to apps, which have to hide them.

use std::collections::HashSet;

/// The block list `loaded`, with the `changes` made while it was being loaded:
/// users blocked (`true`) and unblocked.
pub fn with_changes(
    loaded: impl Iterator<Item = String>,
    changes: Vec<(String, bool)>,
) -> HashSet<String> {
    let mut users: HashSet<String> = loaded.collect();
    for (id, blocked) in changes {
        if blocked {
            users.insert(id);
        } else {
            users.remove(&id);
        }
    }
    users
}

#[cfg(test)]
mod tests {
    use super::with_changes;

    #[test]
    fn changes_made_while_loading_are_kept() {
        let loaded = ["bob", "cat"].map(String::from).into_iter();
        let changes = vec![("bob".into(), false), ("dan".into(), true)];
        let mut users: Vec<String> = with_changes(loaded, changes).into_iter().collect();
        users.sort();
        assert_eq!(users, ["cat", "dan"]);
    }
}
