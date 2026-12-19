//! Kinship relatedness, closeness, home-hearth family queries, fire warmth sharing, and child
//! carrying rules ported from `archive/ts-browser-life19:src/valley/kin.ts`.

use crate::config::ValleyConfig;
use crate::engine::Forager;
use crate::social::Group;
use crate::units::PointCm;

/// Minimal parentage record needed to compute relatedness between any two individuals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Family {
    pub id: usize,
    pub mother_id: Option<usize>,
    pub father_id: Option<usize>,
}

impl Family {
    #[inline]
    pub const fn new(id: usize, mother_id: Option<usize>, father_id: Option<usize>) -> Self {
        Self {
            id,
            mother_id,
            father_id,
        }
    }

    #[inline]
    fn parents(self) -> [Option<usize>; 2] {
        [self.mother_id, self.father_id]
    }
}

#[inline]
const fn is_parent(parent: Family, child: Family) -> bool {
    matches!(child.mother_id, Some(id) if id == parent.id)
        || matches!(child.father_id, Some(id) if id == parent.id)
}

/// Siblings' relatedness: 500 sharing both recorded parents, 250 sharing one, else 0.
#[inline]
const fn siblings(a: Family, b: Family) -> i32 {
    if a.id == b.id {
        return 0;
    }
    let mother = matches!((a.mother_id, b.mother_id), (Some(ma), Some(mb)) if ma == mb);
    let father = matches!((a.father_id, b.father_id), (Some(fa), Some(fb)) if fa == fb);
    if mother && father {
        500
    } else if mother || father {
        250
    } else {
        0
    }
}

/// Relatedness in per mille from the parents recorded at birth (Life 19):
/// - 500: parent and child, or full siblings;
/// - 250: half siblings, grandparent and grandchild, or aunt/uncle and niece/nephew via a full sibling;
/// - 125: first cousins, or aunt/uncle via a half sibling;
/// - 0 otherwise. Founders have no kin.
pub fn relatedness(people: &[Family], a: Family, b: Family) -> i32 {
    if a.id == b.id {
        return 0;
    }
    if is_parent(a, b) || is_parent(b, a) {
        return 500;
    }
    let sib = siblings(a, b);
    if sib > 0 {
        return sib;
    }
    let mut best = 0;
    for (x, y) in [(a, b), (b, a)] {
        for parent_id in y.parents().into_iter().flatten() {
            let parent = people[parent_id];
            if is_parent(x, parent) {
                best = best.max(250);
            }
            let s = siblings(x, parent);
            if s == 500 {
                best = best.max(250);
            } else if s == 250 {
                best = best.max(125);
            }
        }
    }
    for pa in a.parents().into_iter().flatten() {
        for pb in b.parents().into_iter().flatten() {
            if siblings(people[pa], people[pb]) == 500 {
                best = best.max(125);
            }
        }
    }
    best
}

/// Convenience wrapper computing relatedness directly over a slice of [`Forager`] records.
pub fn relatedness_of(people: &[Forager], a: &Forager, b: &Forager) -> i32 {
    if a.id == b.id {
        return 0;
    }
    let fa = a.family();
    let fb = b.family();
    if is_parent(fa, fb) || is_parent(fb, fa) {
        return 500;
    }
    let sib = siblings(fa, fb);
    if sib > 0 {
        return sib;
    }
    let mut best = 0;
    for (x, y) in [(fa, fb), (fb, fa)] {
        for parent_id in y.parents().into_iter().flatten() {
            let parent = people[parent_id].family();
            if is_parent(x, parent) {
                best = best.max(250);
            }
            let s = siblings(x, parent);
            if s == 500 {
                best = best.max(250);
            } else if s == 250 {
                best = best.max(125);
            }
        }
    }
    for pa in fa.parents().into_iter().flatten() {
        for pb in fb.parents().into_iter().flatten() {
            if siblings(people[pa].family(), people[pb].family()) == 500 {
                best = best.max(125);
            }
        }
    }
    best
}

/// Kin: relatedness of 125 per mille or more. Kin never pair.
#[inline]
pub fn are_kin(people: &[Family], a: Family, b: Family) -> bool {
    relatedness(people, a, b) >= 125
}

/// Kin check directly over a slice of [`Forager`] records.
#[inline]
pub fn are_kin_foragers(people: &[Forager], a: &Forager, b: &Forager) -> bool {
    relatedness_of(people, a, b) >= 125
}

/// Relatedness that weighs in giving and asking: a partner counts as 500.
#[inline]
pub fn closeness(people: &[Forager], a: &Forager, b: &Forager) -> i32 {
    if a.partner_id == Some(b.id) {
        500
    } else {
        relatedness_of(people, a, b)
    }
}

/// Whether a person can walk on their own: their walking factor is at least `carry_below_per_mille`.
#[inline]
pub const fn can_walk(config: &ValleyConfig, person: &Forager) -> bool {
    person.nature.walk_per_mille.0 >= config.carry_below_per_mille.0
}

#[inline]
const fn same_hearth(a: PointCm, b: PointCm) -> bool {
    a.x.0 == b.x.0 && a.y.0 == b.y.0
}

/// Living children of `person` who share their hearth, in ID order.
pub fn children_at_home(foragers: &[Forager], person: &Forager) -> Vec<usize> {
    let parent = person.family();
    foragers
        .iter()
        .filter(|child| {
            child.alive
                && is_parent(parent, child.family())
                && same_hearth(person.hearth, child.hearth)
        })
        .map(|child| child.id)
        .collect()
}

/// Whether `person` shares the hearth of a living parent; such a person founds and joins groups
/// only with them.
pub fn lives_with_parent(foragers: &[Forager], person: &Forager) -> bool {
    person.family().parents().into_iter().flatten().any(|id| {
        let parent = &foragers[id];
        parent.alive && same_hearth(parent.hearth, person.hearth)
    })
}

/// IDs of living parents who share `person`'s hearth.
pub fn parents_at_hearth(foragers: &[Forager], person: &Forager) -> Vec<usize> {
    person
        .family()
        .parents()
        .into_iter()
        .flatten()
        .filter(|&id| {
            let parent = &foragers[id];
            parent.alive && same_hearth(parent.hearth, person.hearth)
        })
        .collect()
}

/// Whether a fire warms a sleeper: their group's, or with no group their own or that of an
/// ungrouped living parent at their hearth.
pub fn fire_warms(foragers: &[Forager], groups: &[Group], person: &Forager) -> bool {
    match person.group_id {
        Some(group_id) => groups[group_id].fire_lit,
        None => {
            person.warm
                || parents_at_hearth(foragers, person).into_iter().any(|id| {
                    let parent = &foragers[id];
                    parent.group_id.is_none() && parent.warm
                })
        }
    }
}

/// Person who carries a child who cannot walk: their mother if living, else their father if
/// living, else the living kin of highest relatedness (ties by greater age then lower ID) who
/// can walk and whose load capacity holds the child.
pub fn carrier_of(config: &ValleyConfig, foragers: &[Forager], child: &Forager) -> Option<usize> {
    if let Some(mother_id) = child.mother_id
        && foragers[mother_id].alive
    {
        return Some(mother_id);
    }
    if let Some(father_id) = child.father_id
        && foragers[father_id].alive
    {
        return Some(father_id);
    }
    let mut best: Option<&Forager> = None;
    let mut best_r = 0i32;
    for other in foragers {
        if !other.alive
            || other.id == child.id
            || !can_walk(config, other)
            || other.nature.load_capacity_kg.0 < child.nature.weight_kg.0
        {
            continue;
        }
        let r = relatedness_of(foragers, child, other);
        if r < 125 {
            continue;
        }
        let better = match best {
            None => true,
            Some(prev) => {
                r > best_r
                    || (r == best_r
                        && (other.birth_minute < prev.birth_minute
                            || (other.birth_minute == prev.birth_minute && other.id < prev.id)))
            }
        };
        if better {
            best = Some(other);
            best_r = r;
        }
    }
    best.map(|p| p.id)
}

/// IDs of living kin who share `person`'s hearth.
pub fn kin_at_hearth(foragers: &[Forager], person: &Forager) -> Vec<usize> {
    foragers
        .iter()
        .filter(|other| {
            other.alive
                && other.id != person.id
                && same_hearth(person.hearth, other.hearth)
                && are_kin_foragers(foragers, person, other)
        })
        .map(|other| other.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relatedness_covers_full_life19_pedigree_table() {
        // 0, 1: founders (grandparents)
        // 2, 3: full siblings (children of 0, 1)
        // 4: half sibling of 2, 3 (child of 0, 5)
        // 6: outsider
        // 7: child of 2, 6 (niece/nephew of 3 and 4; grandchild of 0, 1)
        // 8: outsider
        // 9: child of 3, 8 (first cousin of 7)
        let people = vec![
            Family::new(0, None, None),
            Family::new(1, None, None),
            Family::new(2, Some(0), Some(1)),
            Family::new(3, Some(0), Some(1)),
            Family::new(4, Some(0), Some(5)),
            Family::new(5, None, None),
            Family::new(6, None, None),
            Family::new(7, Some(2), Some(6)),
            Family::new(8, None, None),
            Family::new(9, Some(3), Some(8)),
        ];
        assert_eq!(relatedness(&people, people[0], people[0]), 0);
        assert_eq!(relatedness(&people, people[0], people[1]), 0);
        assert_eq!(relatedness(&people, people[0], people[2]), 500);
        assert_eq!(relatedness(&people, people[2], people[3]), 500);
        assert_eq!(relatedness(&people, people[2], people[4]), 250);
        assert_eq!(relatedness(&people, people[0], people[7]), 250);
        assert_eq!(relatedness(&people, people[3], people[7]), 250);
        assert_eq!(relatedness(&people, people[4], people[7]), 125);
        assert_eq!(relatedness(&people, people[7], people[9]), 125);
        assert!(!are_kin(&people, people[0], people[1]));
        assert!(are_kin(&people, people[7], people[9]));
        assert!(!are_kin(&people, people[6], people[8]));
    }
}
