//! Tests of what goes over and of stores used in turns.

use crate::{Bytes, Ledger, Lender, Lending, Store, Wire, from_bytes, read, to_bytes};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Stores of two processes with what is between them.
#[derive(Default)]
struct Office {
    /// Who has the value.
    ledger: Mutex<Ledger>,
    /// The stores.
    stores: OnceLock<Vec<Store<Vec<u32>>>>,
}

impl Office {
    /// Tells the stores what the ledger says.
    fn tell(&self, told: Vec<(u32, Lending)>) {
        let stores = self.stores.get().expect("they were made");
        for (who, what) in told {
            match what {
                Lending::Take(bytes) => stores[who as usize].settle(Some(&bytes)),
                Lending::Return => stores[who as usize].settle(None),
            }
        }
    }
}

/// The way of one of the processes to the ledger.
struct Desk(u32, std::sync::mpsc::Sender<(u32, Option<Vec<u8>>)>);

impl Lender for Desk {
    fn ask(&self, _: &str) {
        let _ = self.1.send((self.0, None));
    }

    fn give(&self, _: &str, value: Vec<u8>) {
        let _ = self.1.send((self.0, Some(value)));
    }

    fn copy(&self, _: &str, _: Vec<u8>) {}
}

/// Values come out as they went in, and broken bytes give nothing.
#[test]
fn packs() {
    let address: IpAddr = "10.1.2.3".parse().expect("an address");
    let value = (
        vec![Some("a".to_owned()), None],
        Bytes(vec![1, 2]),
        Duration::from_millis(1500),
        address,
    );
    let bytes = to_bytes(&value);
    assert_eq!(from_bytes(&bytes), Some(value));
    for end in 0..bytes.len() {
        type All = (Vec<Option<String>>, Bytes, Duration, IpAddr);
        assert_eq!(from_bytes::<All>(&bytes[..end]), None);
    }
    assert_eq!(from_bytes::<Vec<()>>(&u64::MAX.to_le_bytes()), None);
    assert_eq!(from_bytes::<Vec<u32>>(&u64::MAX.to_le_bytes()), None);
}

/// Values come out of a pipe in order.
#[test]
fn sends() {
    let (mut reader, writer) = std::io::pipe().expect("a pipe");
    let wire = Wire::new(writer).expect("a thread");
    wire.send(&7_u32);
    wire.send(&"text".to_owned());
    drop(wire);
    assert_eq!(read::<u32>(&mut reader), Some(7));
    assert_eq!(read::<String>(&mut reader).as_deref(), Some("text"));
    assert_eq!(read::<u32>(&mut reader), None);
}

/// Several processes count up the same value, and none of that is lost.
#[test]
fn takes_turns() {
    let office = Arc::new(Office::default());
    let (sender, receiver) = std::sync::mpsc::channel();
    let stores = (0..3).map(|who| Store::lent(Arc::new(Desk(who, sender.clone())), "count"));
    assert!(office.stores.set(stores.collect()).is_ok());
    let clerk = Arc::clone(&office);
    std::thread::spawn(move || {
        for (who, value) in receiver {
            let told = {
                let mut ledger = clerk.ledger.lock().expect("no panic");
                match value {
                    None => ledger.ask("count", who),
                    Some(value) => ledger.give("count", who, value),
                }
            };
            clerk.tell(told);
        }
    });
    std::thread::scope(|scope| {
        for who in 0..6 {
            let stores = office.stores.get().expect("they were made");
            scope.spawn(move || {
                for turn in 0..300 {
                    stores[who % 3].lock().push(turn);
                }
            });
        }
    });
    let count = office.stores.get().expect("they were made")[0].lock().len();
    assert_eq!(count, 1800);
}

/// What a process had that is gone goes to the next one as it was known last.
#[test]
fn survives() {
    let mut ledger = Ledger::default();
    assert!(matches!(ledger.ask("a", 1)[..], [(1, Lending::Take(_))]));
    assert!(matches!(ledger.ask("a", 2)[..], [(1, Lending::Return)]));
    ledger.copy("a", 1, vec![9]);
    let told = ledger.leave(1);
    assert!(matches!(&told[..], [(_, 2, Lending::Take(value))] if *value == [9]));
}
