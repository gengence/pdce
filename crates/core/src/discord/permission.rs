use super::model::{Guild, Overwrite};
use crate::Id;

pub const ADMINISTRATOR: u64 = 1 << 3;
pub const VIEW_CHANNEL: u64 = 1 << 10;
pub const READ_MESSAGE_HISTORY: u64 = 1 << 16;

#[must_use]
pub fn compute(guild: &Guild, user: Id, roles: &[Id], overwrites: &[Overwrite]) -> u64 {
    if guild.owner_id == Some(user) {
        return u64::MAX;
    }
    let mut permissions = guild
        .roles
        .iter()
        .filter(|role| role.id == guild.id || roles.contains(&role.id))
        .fold(0, |permissions, role| permissions | role.permissions);
    if permissions & ADMINISTRATOR != 0 {
        return u64::MAX;
    }

    let everyone = overwrites
        .iter()
        .filter(|overwrite| overwrite.kind == Overwrite::ROLE && overwrite.id == guild.id);
    let granted = overwrites
        .iter()
        .filter(|overwrite| overwrite.kind == Overwrite::ROLE && roles.contains(&overwrite.id));
    let personal = overwrites
        .iter()
        .filter(|overwrite| overwrite.kind == Overwrite::MEMBER && overwrite.id == user);
    for layer in [
        everyone.collect::<Vec<_>>(),
        granted.collect(),
        personal.collect(),
    ] {
        let allow = layer
            .iter()
            .fold(0, |allow, overwrite| allow | overwrite.allow);
        let deny = layer
            .iter()
            .fold(0, |deny, overwrite| deny | overwrite.deny);
        permissions = permissions & !deny | allow;
    }
    permissions
}

#[must_use]
pub fn readable(guild: &Guild, user: Id, roles: &[Id], overwrites: &[Overwrite]) -> bool {
    let wanted = VIEW_CHANNEL | READ_MESSAGE_HISTORY;
    compute(guild, user, roles, overwrites) & wanted == wanted
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ: u64 = VIEW_CHANNEL | READ_MESSAGE_HISTORY;

    fn guild(owner: u64, roles: &[(u64, u64)]) -> Guild {
        let roles: Vec<_> = roles
            .iter()
            .map(|(id, permissions)| format!(r#"{{"id":"{id}","permissions":"{permissions}"}}"#))
            .collect();
        serde_json::from_str(&format!(
            r#"{{"id":"1","name":"g","owner_id":"{owner}","roles":[{}]}}"#,
            roles.join(",")
        ))
        .unwrap()
    }

    fn overwrite(id: u64, kind: u8, allow: u64, deny: u64) -> Overwrite {
        Overwrite {
            id: Id::new(id),
            kind,
            allow,
            deny,
        }
    }

    fn ids(ids: &[u64]) -> Vec<Id> {
        ids.iter().copied().map(Id::new).collect()
    }

    #[test]
    fn base() {
        let me = Id::new(50);
        let open = guild(7, &[(1, READ), (2, 4)]);
        assert_eq!(compute(&open, me, &[], &[]), READ);
        assert_eq!(compute(&open, me, &ids(&[2]), &[]), READ | 4);
        assert!(readable(&open, me, &[], &[]));

        let closed = guild(7, &[(1, 0), (2, READ)]);
        assert!(!readable(&closed, me, &[], &[]));
        assert!(readable(&closed, me, &ids(&[2]), &[]));
    }

    #[test]
    fn shortcuts() {
        let me = Id::new(50);
        let deny = [overwrite(1, Overwrite::ROLE, 0, READ)];
        let owned = guild(50, &[(1, 0)]);
        assert_eq!(compute(&owned, me, &[], &deny), u64::MAX);
        let admin = guild(7, &[(1, 0), (2, ADMINISTRATOR)]);
        assert_eq!(compute(&admin, me, &ids(&[2]), &deny), u64::MAX);
        assert!(!readable(&admin, me, &[], &deny));
    }

    #[test]
    fn layers() {
        let me = Id::new(50);
        let server = guild(7, &[(1, READ), (2, 0), (3, 0)]);
        let hidden = [overwrite(1, Overwrite::ROLE, 0, VIEW_CHANNEL)];
        assert!(!readable(&server, me, &[], &hidden));

        let role = [
            overwrite(1, Overwrite::ROLE, 0, VIEW_CHANNEL),
            overwrite(2, Overwrite::ROLE, VIEW_CHANNEL, 0),
        ];
        assert!(readable(&server, me, &ids(&[2]), &role));
        assert!(!readable(&server, me, &ids(&[3]), &role));

        let clash = [
            overwrite(2, Overwrite::ROLE, 0, VIEW_CHANNEL),
            overwrite(3, Overwrite::ROLE, VIEW_CHANNEL, 0),
        ];
        assert!(readable(&server, me, &ids(&[2, 3]), &clash));

        let personal = [
            overwrite(2, Overwrite::ROLE, VIEW_CHANNEL, 0),
            overwrite(50, Overwrite::MEMBER, 0, VIEW_CHANNEL),
        ];
        assert!(!readable(&server, me, &ids(&[2]), &personal));
        let other = [overwrite(51, Overwrite::MEMBER, 0, VIEW_CHANNEL)];
        assert!(readable(&server, me, &[], &other));
        let lookalike = [overwrite(50, Overwrite::ROLE, 0, VIEW_CHANNEL)];
        assert!(readable(&server, me, &[], &lookalike));

        let history = [overwrite(1, Overwrite::ROLE, 0, READ_MESSAGE_HISTORY)];
        assert!(!readable(&server, me, &[], &history));
    }
}
