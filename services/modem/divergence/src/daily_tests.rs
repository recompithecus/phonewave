use super::*;

fn noon(d: u32) -> Now {
    now_at(100, at(2026, 4, d, 12, 0, 0))
}

fn limit(book: &mut Book, now: &Now, bytes: u64) {
    book.guard(SIM, now.wall, &ZONE, |g, l, total| {
        g.set_limit(l, bytes, total)
    });
}

#[test]
fn first_skipped_overused_and_last_days() {
    let mut book = Book::default();
    limit(&mut book, &noon(1), 3000);
    assert_eq!(book.daily(SIM, &noon(1), &ZONE).allowance, Some(100));
    assert_eq!(book.daily(SIM, &noon(6), &ZONE).allowance, Some(120));
    book.sims
        .get_mut(SIM)
        .unwrap()
        .add_day(ZONE.day_of(noon(6).wall), 500, 100);
    assert_eq!(book.daily(SIM, &noon(6), &ZONE).allowance, Some(120));
    assert_eq!(book.daily(SIM, &noon(7), &ZONE).allowance, Some(100));
    assert_eq!(book.daily(SIM, &noon(30), &ZONE).allowance, Some(2400));
}

#[test]
fn midday_limit_correction_cycle_and_override() {
    let now = noon(1);
    let mut p = Phone::new();
    p.sample(0, 0, 90, now.wall - 10);
    p.sample(120, 30, 100, now.wall);
    let book = &mut p.book;
    assert_eq!(book.daily(SIM, &now, &ZONE).allowance, None);
    limit(book, &now, 4500);
    assert_eq!(book.take_day_passed(SIM, &now, &ZONE), None);
    limit(book, &now, 3000);
    assert_eq!(book.take_day_passed(SIM, &now, &ZONE), Some((100, 150)));
    assert!(book.check(SIM, now.wall, &ZONE, None).is_empty());
    limit(book, &now, 2700);
    assert_eq!(book.take_day_passed(SIM, &now, &ZONE), None);
    book.correct(SIM, 450, now.wall, &ZONE);
    assert_eq!(
        book.daily(SIM, &now, &ZONE),
        Daily {
            used: 150,
            allowance: Some(80)
        }
    );
    book.set_cycle_day(SIM, CycleDay::new(11).unwrap());
    assert_eq!(book.daily(SIM, &now, &ZONE).allowance, Some(270));
    book.guard(SIM, now.wall, &ZONE, |g, _, _| g.override_cycle());
    assert_eq!(book.daily(SIM, &now, &ZONE).allowance, None);
}

#[test]
fn once_per_date_across_restart_and_zone_change() {
    let now = noon(1);
    let mut book = Book::default();
    limit(&mut book, &now, 30);
    let today = ZONE.day_of(now.wall);
    let sim = book.sims.get_mut(SIM).unwrap();
    sim.add_day(today, 30, 0);
    sim.add_day(today.next(), 1, 0);
    assert_eq!(book.take_day_passed(SIM, &now, &ZONE), Some((1, 30)));
    let dir = tempfile::tempdir().unwrap();
    crate::store::save(dir.path(), &book).unwrap();
    let crate::store::Loaded::Book(mut book) = crate::store::load(dir.path()) else {
        panic!()
    };
    let late = now_at(100, at(2026, 4, 1, 23, 30, 0));
    assert_eq!(
        book.take_day_passed(SIM, &late, &FixedZone(4 * 3600)),
        Some((0, 1))
    );
    assert_eq!(book.take_day_passed(SIM, &late, &ZONE), None);
}

#[test]
fn pending_bytes_wait_for_clock_sync() {
    let now = noon(1);
    let mut p = Phone::new();
    limit(&mut p.book, &now, 30);
    p.synced = false;
    p.sample(0, 0, 90, now.wall - 10);
    p.sample(2, 0, 100, now.wall);
    let early = p.now(100, now.wall);
    assert_eq!(p.book.daily(SIM, &early, &ZONE), Daily::default());
    assert_eq!(p.book.take_day_passed(SIM, &early, &ZONE), None);
    p.book.settle(&now, SIM, &ZONE);
    assert_eq!(p.book.take_day_passed(SIM, &now, &ZONE), Some((1, 2)));
}
