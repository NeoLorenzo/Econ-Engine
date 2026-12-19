//! Hearth rings, group formation, joining, and dissolution
//! ported from `archive/ts-browser-life19:src/valley/social.ts`.

use std::sync::Arc;

use crate::config::ValleyConfig;
use crate::geometry::{distance_sq, ring_offset};
use crate::routes::{Knowledge, NavMap, circle_walkable, route_triangle};
use crate::units::{Cm, Kg, Minute, PointCm};

/// A group: its flag, founding/dissolution minutes, members in join order, hearth slots, and shared fire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: usize,
    pub flag: PointCm,
    pub founded_minute: Minute,
    pub dissolved_minute: Option<Minute>,
    /// Every member that ever joined, in order of joining; `hearth_slots[i]` belongs to `members[i]`.
    pub members: Vec<usize>,
    pub hearth_slots: Vec<usize>,
    pub fire_wood: Kg,
    pub fire_lit: bool,
    /// Cumulative firewood each member placed in the fire, aligned with `members`.
    pub given: Vec<i64>,
    pub fire_burned: i64,
    pub lit_hours: i64,
    pub dark_hours: i64,
}

/// Two ungrouped people met and founded a new group at their midpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundEvent {
    pub minute: Minute,
    pub group_id: usize,
    pub flag: PointCm,
    pub founder_ids: [usize; 2],
    pub hearths: [PointCm; 2],
    pub children: Vec<usize>,
}

/// An ungrouped person met a group member and joined that group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinEvent {
    pub minute: Minute,
    pub group_id: usize,
    pub forager_id: usize,
    pub met_id: usize,
    pub hearth: PointCm,
    pub children: Vec<usize>,
}

/// A group left with one living member (or none) dissolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DissolveEvent {
    pub minute: Minute,
    pub group_id: usize,
    pub survivor_id: Option<usize>,
    pub fire_wood: Kg,
}

/// Event emitted by group formation, joining, or dissolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupEvent {
    Found(FoundEvent),
    Join(JoinEvent),
    Dissolve(DissolveEvent),
}

/// Mutable per-person social state used by group formation, joining, and dissolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocialMember {
    pub id: usize,
    pub alive: bool,
    pub position: PointCm,
    pub hearth: PointCm,
    pub group_id: Option<usize>,
    pub joined_minute: Option<Minute>,
    pub wood: Kg,
    pub known_flags: Vec<usize>,
    pub met_minute: Vec<i64>,
    pub met_position: Vec<Option<PointCm>>,
    pub knowledge: Arc<Knowledge>,
}

/// Nearest living person within `radius` centimetres, breaking distance ties by lowest ID.
pub fn nearest_other(
    self_id: usize,
    origin: PointCm,
    others: &[(usize, bool, PointCm)],
    radius: Cm,
) -> Option<usize> {
    let mut best_id: Option<usize> = None;
    let r = i64::from(radius.0);
    let mut best_sq = (r * r) as u64;
    for &(id, alive, pos) in others {
        if !alive || id == self_id {
            continue;
        }
        let sq = distance_sq(origin, pos);
        if sq < best_sq || (sq == best_sq && best_id.is_none_or(|b| id < b)) {
            best_id = Some(id);
            best_sq = sq;
        }
    }
    best_id
}

/// Slot `slot` on the rings around `flag`, clamped into the valley square `[0, valley_size_cm]`.
pub fn hearth_around(config: &ValleyConfig, flag: PointCm, slot: usize) -> PointCm {
    let offset = ring_offset(config.hut_ring_cm, slot);
    let limit = config.valley_size_cm.0;
    PointCm::new(
        Cm((flag.x.0 + offset.x.0).clamp(0, limit)),
        Cm((flag.y.0 + offset.y.0).clamp(0, limit)),
    )
}

/// Constructs a freshly founded group with no members and an empty, unlit fire.
pub fn new_group(id: usize, flag: PointCm, minute: Minute) -> Group {
    Group {
        id,
        flag,
        founded_minute: minute,
        dissolved_minute: None,
        members: Vec::new(),
        hearth_slots: Vec::new(),
        fire_wood: Kg::ZERO,
        fire_lit: false,
        given: Vec::new(),
        fire_burned: 0,
        lit_hours: 0,
        dark_hours: 0,
    }
}

/// Groups created at valley start: none when `scattered`, else one group around `camp`.
pub fn starting_groups(
    config: &ValleyConfig,
    camp: PointCm,
    members: &mut [SocialMember],
) -> Vec<Group> {
    if config.scattered {
        return Vec::new();
    }
    let mut group = new_group(0, camp, Minute::ZERO);
    for member in members.iter_mut() {
        member.group_id = Some(0);
        member.joined_minute = Some(Minute::ZERO);
        member.known_flags = vec![0];
        group.members.push(member.id);
        group.hearth_slots.push(member.id);
        group.given.push(0);
    }
    vec![group]
}

fn available_slot(
    config: &ValleyConfig,
    nav: &NavMap,
    group: &Group,
    forager_id: usize,
    can_route: &dyn Fn(usize, PointCm) -> bool,
) -> Option<usize> {
    let maximum_ring = (i64::from(config.perception_radius_cm.0) + i64::from(config.hut_ring_cm.0)
        - 1)
    .div_euclid(i64::from(config.hut_ring_cm.0));
    let maximum_slots = (4 * maximum_ring * (maximum_ring + 1)) as usize;
    for slot in 0..maximum_slots {
        if group.hearth_slots.contains(&slot) {
            continue;
        }
        let point = hearth_around(config, group.flag, slot);
        if circle_walkable(&nav.mesh, point, Cm(100)) && can_route(forager_id, point) {
            return Some(slot);
        }
    }
    None
}

fn join_one(
    config: &ValleyConfig,
    group: &mut Group,
    member: &mut SocialMember,
    minute: Minute,
    slot: usize,
) {
    member.group_id = Some(group.id);
    member.joined_minute = Some(minute);
    member.hearth = hearth_around(config, group.flag, slot);
    group.hearth_slots.push(slot);
    group.members.push(member.id);
    group.given.push(0);
    if !member.known_flags.contains(&group.id) {
        member.known_flags.push(group.id);
    }
}

fn join_family(
    config: &ValleyConfig,
    group: &mut Group,
    members: &mut [SocialMember],
    parent_idx: usize,
    minute: Minute,
    slot: usize,
    children_at_home: &[usize],
) -> Vec<usize> {
    join_one(config, group, &mut members[parent_idx], minute, slot);
    let mut joined = Vec::new();
    for &child_id in children_at_home {
        if let Some(child_idx) = members
            .iter()
            .position(|m| m.id == child_id && m.group_id.is_none())
        {
            join_one(config, group, &mut members[child_idx], minute, slot);
            joined.push(child_id);
        }
    }
    joined
}

/// Family and routing queries injected into [`meet`] so `social` stays decoupled from Stage F `kin`/`engine`.
pub struct MeetHooks<'a> {
    pub lives_with_parent: &'a dyn Fn(usize) -> bool,
    pub children_at_home: &'a dyn Fn(usize) -> Vec<usize>,
    pub can_route: &'a dyn Fn(usize, PointCm) -> bool,
}

/// An ungrouped person meets the nearest living person within talking distance recorded at `minute`,
/// either joining their group or founding a new group at their midpoint.
pub fn meet(
    config: &ValleyConfig,
    nav: &NavMap,
    groups: &mut Vec<Group>,
    members: &mut [SocialMember],
    forager_idx: usize,
    minute: Minute,
    hooks: &MeetHooks<'_>,
) -> Option<GroupEvent> {
    let forager_id = members[forager_idx].id;
    let forager_pos = members[forager_idx].position;
    if members[forager_idx].group_id.is_some() || (hooks.lives_with_parent)(forager_id) {
        return None;
    }

    let seen: Vec<(usize, bool, PointCm)> = members
        .iter()
        .filter_map(|person| {
            let met_at = members[forager_idx].met_minute.get(person.id).copied()?;
            if met_at != minute.0 {
                return None;
            }
            if person.group_id.is_none() && (hooks.lives_with_parent)(person.id) {
                return None;
            }
            let pos = members[forager_idx]
                .met_position
                .get(person.id)
                .copied()
                .flatten()?;
            Some((person.id, person.alive, pos))
        })
        .collect();
    let other_id = nearest_other(forager_id, forager_pos, &seen, config.talk_radius_cm)?;
    let other_idx = members.iter().position(|m| m.id == other_id)?;

    if let Some(group_id) = members[other_idx].group_id {
        let slot = available_slot(config, nav, &groups[group_id], forager_id, hooks.can_route)?;
        let kids = (hooks.children_at_home)(forager_id);
        let children = join_family(
            config,
            &mut groups[group_id],
            members,
            forager_idx,
            minute,
            slot,
            &kids,
        );
        return Some(GroupEvent::Join(JoinEvent {
            minute,
            group_id,
            forager_id,
            met_id: other_id,
            hearth: members[forager_idx].hearth,
            children,
        }));
    }

    let observed = members[forager_idx]
        .met_position
        .get(other_id)
        .copied()
        .flatten()?;
    let flag = PointCm::new(
        Cm((forager_pos.x.0 + observed.x.0).div_euclid(2)),
        Cm((forager_pos.y.0 + observed.y.0).div_euclid(2)),
    );
    if !circle_walkable(&nav.mesh, flag, Cm(100))
        || route_triangle(nav, &members[forager_idx].knowledge, flag, None).is_none()
        || route_triangle(nav, &members[other_idx].knowledge, flag, None).is_none()
    {
        return None;
    }

    let mut group = new_group(groups.len(), flag, minute);
    let first_slot = available_slot(config, nav, &group, forager_id, hooks.can_route)?;
    group.hearth_slots.push(first_slot);
    let other_slot = available_slot(config, nav, &group, other_id, hooks.can_route)?;
    group.hearth_slots.clear();

    let kids_a = (hooks.children_at_home)(forager_id);
    let kids_b = (hooks.children_at_home)(other_id);
    let mut children = join_family(
        config,
        &mut group,
        members,
        forager_idx,
        minute,
        first_slot,
        &kids_a,
    );
    children.extend(join_family(
        config, &mut group, members, other_idx, minute, other_slot, &kids_b,
    ));
    let group_id = group.id;
    let hearths = [members[forager_idx].hearth, members[other_idx].hearth];
    groups.push(group);

    Some(GroupEvent::Found(FoundEvent {
        minute,
        group_id,
        flag,
        founder_ids: [forager_id, other_id],
        hearths,
        children,
    }))
}

/// Members of `group` who are still alive and belong to it.
pub fn living_members(group: &Group, members: &[SocialMember]) -> Vec<usize> {
    group
        .members
        .iter()
        .copied()
        .filter(|&id| {
            members
                .iter()
                .any(|m| m.id == id && m.alive && m.group_id == Some(group.id))
        })
        .collect()
}

/// Dissolves a group left with one living member or none; a sole survivor reclaims the fire's wood.
pub fn dissolve_if_alone(
    groups: &mut [Group],
    members: &mut [SocialMember],
    group_id: usize,
    minute: Minute,
) -> Option<DissolveEvent> {
    if groups[group_id].dissolved_minute.is_some() {
        return None;
    }
    let living = living_members(&groups[group_id], members);
    if living.len() > 1 {
        return None;
    }
    groups[group_id].dissolved_minute = Some(minute);
    groups[group_id].fire_lit = false;
    let survivor_id = living.first().copied();
    let fire_wood = if survivor_id.is_some() {
        let w = groups[group_id].fire_wood;
        groups[group_id].fire_wood = Kg::ZERO;
        w
    } else {
        Kg::ZERO
    };
    if let Some(sid) = survivor_id
        && let Some(survivor) = members.iter_mut().find(|m| m.id == sid)
    {
        survivor.group_id = None;
        survivor.joined_minute = None;
        survivor.wood = Kg(survivor.wood.0 + fire_wood.0);
    }
    Some(DissolveEvent {
        minute,
        group_id,
        survivor_id,
        fire_wood,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::distance;
    use crate::layout::generate_layout;
    use crate::routes::nav_from_layout;

    fn make_member(id: usize, x: i32, tri_count: usize, people: usize) -> SocialMember {
        let pos = PointCm::new(Cm(x), Cm(40_000));
        let mut knowledge = Knowledge::new_empty(tri_count);
        knowledge.fill_all();
        SocialMember {
            id,
            alive: true,
            position: pos,
            hearth: pos,
            group_id: None,
            joined_minute: None,
            wood: Kg::ZERO,
            known_flags: Vec::new(),
            met_minute: vec![-1; people],
            met_position: vec![None; people],
            knowledge: Arc::new(knowledge),
        }
    }

    #[test]
    fn puts_eight_hearths_on_ring_one_and_sixteen_on_ring_two() {
        let c = ValleyConfig::flat_land();
        let flag = PointCm::new(Cm(40_000), Cm(40_000));
        for slot in 0..24 {
            let p = hearth_around(&c, flag, slot);
            let ring = (distance(flag, p).0 + c.hut_ring_cm.0 / 2) / c.hut_ring_cm.0;
            assert_eq!(ring, if slot < 8 { 1 } else { 2 }, "slot={slot}");
        }
    }

    #[test]
    fn meets_founds_joins_and_dissolves_groups_returning_fire_wood() {
        let mut c = ValleyConfig::flat_land();
        c.scattered = true;
        c.founders = 3;
        c.valley_size_cm = Cm(80_000);
        let layout = generate_layout(&c).expect("layout");
        let nav = nav_from_layout(&c, &layout);
        let tri_count = nav.mesh.triangles;

        let mut members = vec![
            make_member(0, 40_000, tri_count, 3),
            make_member(1, 41_000, tri_count, 3),
            make_member(2, 42_000, tri_count, 3),
        ];
        let mut groups = Vec::new();
        let no_parent = |_: usize| false;
        let no_kids = |_: usize| Vec::new();
        let always_route = |_: usize, _: PointCm| true;
        let hooks = MeetHooks {
            lives_with_parent: &no_parent,
            children_at_home: &no_kids,
            can_route: &always_route,
        };

        // Nobody seen yet -> no group founded.
        assert!(meet(&c, &nav, &mut groups, &mut members, 0, Minute(600), &hooks).is_none());

        // Person 0 sees person 1 -> founds group 0 at midpoint without moving either person.
        let m1_pos = members[1].position;
        members[0].met_minute[1] = 600;
        members[0].met_position[1] = Some(m1_pos);
        let founded =
            meet(&c, &nav, &mut groups, &mut members, 0, Minute(600), &hooks).expect("found");
        match founded {
            GroupEvent::Found(f) => {
                assert_eq!(f.group_id, 0);
                assert_eq!(f.flag, PointCm::new(Cm(40_500), Cm(40_000)));
                assert_eq!(f.founder_ids, [0, 1]);
            }
            other => panic!("expected Found, got {other:?}"),
        }
        assert_eq!(members[0].position, PointCm::new(Cm(40_000), Cm(40_000)));
        assert_eq!(members[1].position, PointCm::new(Cm(41_000), Cm(40_000)));

        // Person 2 sees person 1 -> joins group 0.
        members[2].met_minute[1] = 600;
        members[2].met_position[1] = Some(m1_pos);
        let joined =
            meet(&c, &nav, &mut groups, &mut members, 2, Minute(600), &hooks).expect("join");
        assert!(matches!(joined, GroupEvent::Join(_)));
        assert_eq!(groups[0].members, vec![0, 1, 2]);

        // Already a member -> cannot found or switch groups.
        assert!(meet(&c, &nav, &mut groups, &mut members, 0, Minute(601), &hooks).is_none());

        // Two members die -> sole survivor gets fire wood without moving hearth.
        groups[0].fire_wood = Kg(7);
        members[0].wood = Kg(2);
        members[1].alive = false;
        members[2].alive = false;
        let saved_hearth = members[0].hearth;
        let dissolved =
            dissolve_if_alone(&mut groups, &mut members, 0, Minute(700)).expect("dissolve");
        assert_eq!(dissolved.survivor_id, Some(0));
        assert_eq!(dissolved.fire_wood, Kg(7));
        assert_eq!(members[0].wood, Kg(9));
        assert_eq!(members[0].group_id, None);
        assert_eq!(members[0].hearth, saved_hearth);
        assert_eq!(groups[0].dissolved_minute, Some(Minute(700)));
    }
}
