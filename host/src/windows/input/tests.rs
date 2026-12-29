use super::{Event::*, Failure, Input};
use anyhow::Result;
use std::cell::Cell;

#[test]
fn denied_move_never_clicks_the_old_target_or_reports_cursor_feedback() -> Result<()> {
    let mut attempts = Vec::new();
    let mut input = Input::new(|event| {
        attempts.push(event);
        if event == Move(12, 34) {
            return Err(Failure::Rejected);
        }
        Ok(())
    });
    assert_eq!(input.mouse((12, 34), 2, true)?, None);
    assert_eq!(input.mouse((12, 34), 4, true)?, None);
    assert_eq!(input.mouse((90, 80), 0, false)?, Some((90, 80)));
    assert_eq!(attempts, [Move(12, 34), Move(12, 34), Move(90, 80)]);
    Ok(())
}

#[test]
fn rejected_inputs_are_dropped_and_fresh_events_still_work() -> Result<()> {
    let blocked = Cell::new(true);
    let mut accepted = Vec::new();
    let mut input = Input::new(|event| {
        if blocked.get() && !matches!(event, Move(..)) {
            return Err(Failure::Rejected);
        }
        accepted.push(event);
        Ok(())
    });
    assert!(!input.dispatch(Key(30, true))?);
    let first = input.last_report.unwrap();
    input.mouse((1, 2), 2, true)?;
    input.mouse((1, 2), 4, true)?;
    assert_eq!(input.last_report, Some(first));
    assert!(input.held.controls().is_empty());
    blocked.set(false);
    input.dispatch(Key(30, false))?;
    // A rejected press (or a click used only for transfer) must not move
    // the pointer on the unmatched release either.
    assert_eq!(input.mouse((3, 4), 2, false)?, None);
    input.dispatch(Key(30, true))?;
    input.mouse((5, 6), 2, true)?;
    input.mouse((7, 8), 5, true)?;
    input.release()?;
    assert_eq!(
        accepted,
        [
            Move(1, 2),
            Move(1, 2),
            Key(30, true),
            Move(5, 6),
            Button(2, true),
            Move(7, 8),
            Wheel(5),
            Button(2, false),
            Key(30, false)
        ]
    );
    Ok(())
}

#[test]
fn failed_key_up_blocks_new_input_until_cleanup_succeeds() -> Result<()> {
    let blocked = Cell::new(false);
    let mut delivered = Vec::new();
    let mut input = Input::new(|event| {
        if blocked.get() && event == Key(42, false) {
            return Err(Failure::Rejected);
        }
        delivered.push(event);
        Ok(())
    });
    input.dispatch(Key(42, true))?;
    blocked.set(true);
    assert!(!input.dispatch(Key(42, false))?);
    assert!(!input.dispatch(Key(46, true))?);
    assert_eq!(input.mouse((8, 9), 0, false)?, None);
    blocked.set(false);
    assert!(input.dispatch(Key(44, true))?);
    input.release()?;
    assert_eq!(
        delivered,
        [Key(42, true), Key(42, false), Key(44, true), Key(44, false)]
    );
    Ok(())
}

#[test]
fn rejection_releases_only_this_sessions_controls() -> Result<()> {
    let mut a_events = Vec::new();
    let mut b_events = Vec::new();
    let mut a = Input::new(|event| {
        if event == Wheel(7) {
            return Err(Failure::Rejected);
        }
        a_events.push(event);
        Ok(())
    });
    let mut b = Input::new(|event| {
        b_events.push(event);
        Ok(())
    });
    a.dispatch(Key(0x11d, true))?;
    a.dispatch(Button(3, true))?;
    b.dispatch(Key(0x11d, true))?;
    assert!(!a.dispatch(Wheel(7))?);
    assert!(a.held.controls().is_empty());
    b.release()?;
    assert_eq!(
        a_events,
        [Key(0x11d, true), Button(3, true), Button(3, false)]
    );
    assert_eq!(b_events, [Key(0x11d, false)]);
    Ok(())
}

#[test]
fn channel_loss_is_fatal_and_does_not_poison_next_session() -> Result<()> {
    let down = Key(56, true);
    {
        let mut input = Input::new(|event| {
            if event == down {
                Ok(())
            } else {
                Err(Failure::Unavailable)
            }
        });
        assert!(input.dispatch(down)?);
        assert!(input.mouse((3, 4), 0, false).is_err());
        assert!(input.release().is_err());
    }
    let mut calls = Vec::new();
    let mut next = Input::new(|event| {
        calls.push(event);
        Ok(())
    });
    next.dispatch(down)?;
    next.release()?;
    assert_eq!(calls, [down, Key(56, false)]);
    Ok(())
}
