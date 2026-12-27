//! `Temporal.Now`.

use super::Slot;
use crate::object::Obj;
use crate::shape::Attributes;
use crate::value::Result;
use crate::vm::{Args, Vm};
use std::time::SystemTime;
use time::calendar::Calendar;
use time::instant::TimeZone;
use time::plain::DateTime;

/// Returns the nanoseconds since 1970.
fn nanoseconds() -> i128 {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    now.map_or(0, |now| now.as_nanos() as i128)
}

/// Returns the time zone given to a function, or the local one.
fn zone(vm: &Vm, args: &Args) -> Result<TimeZone> {
    if args.get(0).is_undefined() {
        return Ok(TimeZone::Named(vm.zone.borrow().clone()));
    }
    vm.to_zone(args.get(0))
}

/// Returns what clocks show now in the time zone given to a function.
fn local(vm: &Vm, args: &Args) -> Result<DateTime> {
    zone(vm, args).map(|zone| zone.local(nanoseconds()))
}

/// Adds the object.
pub(super) fn install(vm: &Vm, space: Obj) {
    let object = vm.new_object();
    vm.add_tag(object, "Temporal.Now");
    vm.put(space, vm.key("Now"), object.into(), Attributes::HIDDEN);
    vm.add_methods(
        object,
        &[
            ("timeZoneId", 0, |vm, _| {
                Ok(vm.text(&vm.zone.borrow().name.clone()))
            }),
            ("instant", 0, |vm, _| Ok(vm.new_instant(nanoseconds()))),
            ("plainDateTimeISO", 0, |vm, args| {
                let local = local(vm, args)?;
                Ok(vm.new_temporal(Slot::DateTime(local, Calendar::Iso)))
            }),
            ("zonedDateTimeISO", 0, |vm, args| {
                let zone = zone(vm, args)?;
                Ok(vm.new_temporal(Slot::Zoned(nanoseconds(), zone, Calendar::Iso)))
            }),
            ("plainDateISO", 0, |vm, args| {
                let local = local(vm, args)?;
                Ok(vm.new_temporal(Slot::Date(local.date, Calendar::Iso)))
            }),
            ("plainTimeISO", 0, |vm, args| {
                Ok(vm.new_time(local(vm, args)?.time))
            }),
        ],
    );
}
