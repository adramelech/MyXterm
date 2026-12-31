use super::*;

/// Hosts (0) in front, then tabs 1 to `n`.
fn row(n: u64) -> Vec<u64> {
    (0..=n).collect()
}

fn put(keys: &[u64], order: &[usize]) -> Vec<u64> {
    order.iter().map(|&i| keys[i]).collect()
}

fn in_order(g: &Groups, keys: &[u64]) -> bool {
    g.arrange(keys, 1).into_iter().eq(0..keys.len())
}

/// Tabs 2 and 3 in a group, 1 before it, 4 and 5 after it.
fn sample() -> (Groups, Vec<u64>, GroupId) {
    let mut g = Groups::default();
    let id = g.create("Core", "Group", Colour::Blue, 2);
    assert!(g.join(3, id));
    (g, row(5), id)
}

#[test]
fn pinned_tabs_stand_behind_hosts_and_groups_together() {
    let mut g = Groups::default();
    let keys = row(6);
    g.set_pinned(5, true);
    let id = g.create("Core", "Group", Colour::Blue, 2);
    g.join(6, id);
    let now = put(&keys, &g.arrange(&keys, 1));
    assert_eq!(now, [0, 5, 1, 2, 6, 3, 4]);
    assert!(in_order(&g, &now));
}

#[test]
fn pinning_takes_a_tab_out_of_its_group_and_an_empty_group_goes() {
    let (mut g, _, id) = sample();
    g.set_pinned(2, true);
    assert!(g.is_pinned(2) && g.group_of(2).is_none());
    assert!(g.group(id).is_some());
    g.forget(3);
    assert!(g.group(id).is_none(), "its last tab closed");
    assert!(!g.join(1, id));
    g.set_pinned(2, false);
    assert!(!g.is_pinned(2));
}

#[test]
fn a_step_stays_in_the_group_and_jumps_over_a_foreign_one() {
    let (g, keys, _) = sample();
    let step = |i, left| g.step(&keys, 1, i, left).map(|o| put(&keys, &o));
    assert_eq!(step(0, false), None, "Hosts");
    assert_eq!(step(1, true), None, "never before Hosts");
    assert_eq!(step(1, false), Some(vec![0, 2, 3, 1, 4, 5]));
    assert_eq!(step(2, false), Some(vec![0, 1, 3, 2, 4, 5]));
    assert_eq!(step(2, true), None, "the group's edge");
    assert_eq!(step(3, false), None);
    assert_eq!(step(4, true), Some(vec![0, 1, 4, 2, 3, 5]));
    assert_eq!(step(5, false), None);
}

#[test]
fn a_step_never_crosses_the_pinned_tabs() {
    let mut g = Groups::default();
    let keys = row(4);
    g.set_pinned(1, true);
    g.set_pinned(2, true);
    assert_eq!(g.step(&keys, 1, 3, true), None);
    assert_eq!(g.step(&keys, 1, 2, false), None);
    let o = g.step(&keys, 1, 2, true).expect("among the pinned");
    assert_eq!(put(&keys, &o), [0, 2, 1, 3, 4]);
}

#[test]
fn a_group_steps_as_a_whole() {
    let (mut g, keys, id) = sample();
    let l = g.step_group(&keys, 1, id, true).expect("left");
    assert_eq!(put(&keys, &l), [0, 2, 3, 1, 4, 5]);
    let r = g.step_group(&keys, 1, id, false).expect("right");
    assert_eq!(put(&keys, &r), [0, 1, 4, 2, 3, 5]);
    g.set_pinned(1, true);
    assert_eq!(
        g.step_group(&keys, 1, id, true),
        None,
        "not among the pinned"
    );
}

#[test]
fn a_dropped_tab_joins_what_it_is_dropped_on() {
    let (mut g, keys, id) = sample();
    let o = g.drop_tab(&keys, 1, 5, Onto::Tab(3)).expect("moved");
    assert_eq!(put(&keys, &o), [0, 1, 2, 5, 3, 4]);
    assert_eq!(g.group_of(5).map(|g| g.id), Some(id));

    let (mut g, keys, _) = sample();
    let o = g.drop_tab(&keys, 1, 2, Onto::Tab(4)).expect("moved");
    assert_eq!(put(&keys, &o), [0, 1, 3, 4, 2, 5]);
    assert!(g.group_of(2).is_none(), "it left");

    let (mut g, keys, _) = sample();
    let o = g.drop_tab(&keys, 1, 3, Onto::End).expect("moved");
    assert_eq!(put(&keys, &o), [0, 1, 2, 4, 5, 3]);
    assert!(g.group_of(3).is_none());
}

#[test]
fn a_drop_on_the_label_joins_first_or_last_when_folded() {
    let (mut g, keys, id) = sample();
    let o = g.drop_tab(&keys, 1, 5, Onto::Group(id)).expect("moved");
    assert_eq!(put(&keys, &o), [0, 1, 5, 2, 3, 4]);
    let (mut g, keys, id) = sample();
    g.set_folded(id, true);
    let o = g.drop_tab(&keys, 1, 1, Onto::Group(id)).expect("moved");
    assert_eq!(put(&keys, &o), [0, 2, 3, 1, 4, 5]);
    let (mut g, keys, id) = sample();
    let o = g
        .drop_tab(&keys, 1, 3, Onto::Group(id))
        .expect("its own label");
    assert_eq!(put(&keys, &o), [0, 1, 3, 2, 4, 5]);
}

#[test]
fn a_drop_among_the_pinned_tabs_pins_nothing() {
    let mut g = Groups::default();
    let keys = row(4);
    g.set_pinned(1, true);
    g.set_pinned(2, true);
    let o = g.drop_tab(&keys, 1, 4, Onto::Tab(1)).expect("moved");
    assert_eq!(put(&keys, &o), [0, 1, 2, 4, 3]);
    assert!(!g.is_pinned(4));
    assert_eq!(
        g.drop_tab(&keys, 1, 2, Onto::End),
        None,
        "a pinned tab stays among them"
    );
    assert_eq!(g.drop_tab(&keys, 1, 0, Onto::End), None, "Hosts");
    assert_eq!(g.drop_tab(&keys, 1, 3, Onto::Tab(3)), None);
}

#[test]
fn every_drop_leaves_the_row_in_order_and_whole() {
    for from in 0..8 {
        for onto in (0..9).map(Onto::Tab).chain([Onto::End]) {
            let mut g = Groups::default();
            let keys = row(7);
            g.set_pinned(1, true);
            g.set_pinned(2, true);
            let id = g.create("a", "", Colour::Blue, 3);
            g.join(4, id);
            let b = g.create("b", "", Colour::Green, 6);
            g.join(7, b);
            if let Some(o) = g.drop_tab(&keys, 1, from, onto) {
                let now = put(&keys, &o);
                assert!(in_order(&g, &now), "{from} {onto:?}: {now:?}");
                let mut all = now.clone();
                all.sort_unstable();
                assert_eq!(all, keys);
            }
            for id in g.among(&keys) {
                if let Some(o) = g.drop_group(&keys, 1, id, onto) {
                    assert_eq!(put(&keys, &o).len(), keys.len());
                }
            }
        }
    }
}

#[test]
fn a_dropped_group_takes_a_place_between_other_tabs() {
    let (mut g, keys, id) = sample();
    let o = g.drop_group(&keys, 1, id, Onto::End).expect("moved");
    assert_eq!(put(&keys, &o), [0, 1, 4, 5, 2, 3]);
    let other = g.create("b", "", Colour::Green, 4);
    g.join(5, other);
    let o = g.drop_group(&keys, 1, id, Onto::Tab(5)).expect("moved");
    assert_eq!(
        put(&keys, &o),
        [0, 1, 4, 5, 2, 3],
        "not into the other group"
    );
    assert_eq!(g.drop_group(&keys, 1, id, Onto::Tab(3)), None, "on itself");
}

#[test]
fn a_folded_group_shows_its_label_and_the_active_tab() {
    let (mut g, keys, id) = sample();
    g.set_folded(id, true);
    assert_eq!(
        g.items(&keys, Some(1)),
        [
            Item::Tab(0),
            Item::Tab(1),
            Item::Label(id),
            Item::Tab(4),
            Item::Tab(5)
        ]
    );
    assert_eq!(
        g.items(&keys, Some(3))[2..4],
        [Item::Label(id), Item::Tab(3)]
    );
    assert_eq!(g.next_shown(&keys, 1, 1), Some(4), "over the folded ones");
    assert_eq!(g.next_shown(&keys, 0, -1), Some(5));
    assert_eq!(g.next_shown(&keys, 5, 1), Some(0));
    g.set_folded(id, false);
    assert_eq!(g.next_shown(&keys, 1, 1), Some(2));
}

#[test]
fn a_tab_opened_from_a_grouped_one_is_in_its_group() {
    let (mut g, _, id) = sample();
    let keys = [0, 1, 2, 9, 3, 4, 5];
    g.opened_beside(&keys, 3);
    assert_eq!(g.group_of(9).map(|g| g.id), Some(id));
    g.opened_beside(&[0, 1, 8], 2);
    assert!(g.group_of(8).is_none());
    g.set_pinned(4, true);
    g.opened_beside(&[0, 3, 4], 2);
    assert!(g.is_pinned(4), "a place of its own");
}

#[test]
fn a_tab_that_changes_its_key_keeps_its_place() {
    let (mut g, _, id) = sample();
    g.rekey(2, 20);
    g.rekey(3, 30);
    assert_eq!(g.group_of(20).map(|g| g.id), Some(id));
    assert!(g.group_of(2).is_none());
    assert!(g.group(id).is_some());
}

#[test]
fn names_are_one_line_and_short() {
    assert_eq!(clean_name("  a\nb\u{202e}\t "), "a b");
    assert_eq!(clean_name(&"x".repeat(100)).len(), MAX_NAME);
    let (mut g, _, id) = sample();
    g.rename(id, " \n");
    assert_eq!(g.group(id).map(|g| g.name.as_str()), Some("Core"));
    let n = g.create("", "Group 2", Colour::Grey, 5);
    assert_eq!(g.group(n).map(|g| g.name.as_str()), Some("Group 2"));
}

#[test]
fn colours_are_read_by_id_and_given_out_in_turn() {
    for c in Colour::ALL {
        assert_eq!(Colour::from_id(c.id()), c);
    }
    assert_eq!(Colour::from_id("ultraviolet"), Colour::Blue);
    let (g, _, _) = sample();
    assert_eq!(g.next_colour(), Colour::Violet);
}

#[test]
fn a_dissolved_group_leaves_its_tabs() {
    let (mut g, keys, id) = sample();
    g.dissolve(id);
    assert!(g.all().is_empty() && g.among(&keys).is_empty());
}
