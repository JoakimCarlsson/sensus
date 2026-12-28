//! Tests of graphs.

use super::buffer::{Clip, Player};
use super::convolver::Convolver;
use super::engine::Engine;
use super::oscillator::{Form, Oscillator, Wave};
use super::plain::{Constant, Gain};
use super::spectrum::Spectrum;
use super::{DESTINATION, Graph, News, NoHost, Node, Param, Port, QUANTUM, delay::Delay};
use std::sync::Arc;

/// Computes some quanta and returns the first channel.
fn play(graph: &mut Graph, quanta: usize) -> Vec<f32> {
    let mut all = Vec::new();
    for _ in 0..quanta {
        graph.render(&mut NoHost);
        all.extend_from_slice(graph.heard().channel(0));
    }
    all
}

/// Makes a parameter that may have any value.
fn param(value: f32) -> Param {
    Param::new(value, f32::MIN, f32::MAX)
}

/// Makes a source that plays 1 from the start on.
fn ones() -> Node {
    let mut source = Constant::default();
    source.schedule.start = Some(0.0);
    Node::new(source, 0, 1, vec![param(1.0)])
}

#[test]
fn spectra_turn_back_into_samples() {
    for size in [4, 8, 256, 2048] {
        let samples: Vec<f32> = (0..size).map(|at| ((at * 7 + 3) % 11) as f32).collect();
        let spectrum = Spectrum::new(size);
        let count = spectrum.lines();
        let (mut re, mut im) = (vec![0.0; count], vec![0.0; count]);
        spectrum.forward(&samples, &mut re, &mut im);
        let sum: f32 = samples.iter().sum();
        assert!((re[0] - f64::from(sum)).abs() < f64::from(0.01 * sum));
        let mut back = vec![0.0; size];
        spectrum.inverse(&mut re, &mut im, &mut back);
        for (own, back) in samples.iter().zip(back) {
            assert!((own - back / (size / 2) as f32).abs() < 1e-3);
        }
    }
}

#[test]
fn ramps_reach_their_goals() {
    let mut graph = Graph::new(128.0, 1, QUANTUM);
    let source = graph.add(ones());
    graph.connect(source, 0, DESTINATION, Port::Input(0));
    let offset = &mut graph.node(source).params[0];
    offset.set(0.0, 0.0, 0.0).unwrap();
    offset.ramp(1.0, 1.0, false, 0.0).unwrap();
    offset.approach(0.0, 2.0, 0.5, 0.0).unwrap();
    let out = play(&mut graph, 3);
    assert_eq!(out[64], 0.5);
    assert_eq!(out[128], 1.0);
    assert_eq!(out[256], 1.0);
    assert!((out[256 + 64] - (-1f32).exp()).abs() < 1e-6);
}

#[test]
fn delays_are_exact() {
    let mut graph = Graph::new(48_000.0, 1, QUANTUM);
    let source = graph.add(ones());
    let delay = Delay::new(1.0, 48_000.0, QUANTUM);
    let delay = graph.add(Node::new(delay, 1, 1, vec![param(300.0 / 48_000.0)]));
    graph.connect(source, 0, delay, Port::Input(0));
    graph.connect(delay, 0, DESTINATION, Port::Input(0));
    let out = play(&mut graph, 4);
    assert_eq!(out[299], 0.0);
    assert!((out[300] - 1.0).abs() < 1e-4);
}

/// Returns what is heard of samples in a room, computed `size` at once.
fn in_room(samples: Vec<f32>, answer: Vec<f32>, size: usize, length: usize) -> Vec<f32> {
    let clip = |samples: Vec<f32>| Clip {
        rate: 48_000.0,
        length: samples.len(),
        channels: vec![Arc::new(samples)],
    };
    let mut graph = Graph::new(48_000.0, 1, size);
    let mut player = Player::default();
    player.play(clip(samples));
    player.start(0.0, 0.0, None);
    let source = graph.add(Node::new(player, 0, 1, vec![param(1.0), param(0.0)]));
    let mut room = Convolver::default();
    room.set(Some(&clip(answer)), false, size);
    let room = graph.add(Node::new(room, 1, 1, Vec::new()));
    graph.connect(source, 0, room, Port::Input(0));
    graph.connect(room, 0, DESTINATION, Port::Input(0));
    play(&mut graph, length.div_ceil(size))
}

#[test]
fn rooms_answer_with_all_their_parts() {
    let answer: Vec<f32> = (0..20_000)
        .map(|at| ((at * 37 + 11) % 101) as f32 / 101.0 - 0.5)
        .collect();
    for size in [1, 13, 100, QUANTUM, 441, 8192, 30_000] {
        let out = in_room(vec![0.0, 1.0], answer.clone(), size, 25_600);
        for (at, own) in answer.iter().enumerate() {
            assert!((out[at + 1] - own).abs() < 1e-4, "{size} {at}");
        }
        assert!(out[20_002..].iter().all(|own| own.abs() < 1e-4));
    }
}

#[test]
fn rooms_are_exact() {
    let count = 44_100;
    let out = in_room(vec![1.0; count], vec![1.0; count], QUANTUM, 6 * count);
    let wanted = |at: usize| (at + 1).min((2 * count).saturating_sub(at + 1)) as f32;
    let error = |at: usize| (out[at] - wanted(at)).abs();
    let worst = (0..2 * count).max_by(|a, b| error(*a).total_cmp(&error(*b)));
    let worst = worst.unwrap_or_default();
    let far = |error: f32, of: f32| 20.0 * (error / of).log10();
    let of = [error(worst), wanted(worst)];
    assert!(far(of[0], of[1]) <= -124.41, "{worst} {of:?}");
    let tail = out[2 * count..]
        .iter()
        .fold(0f32, |most, own| most.max(own.abs()));
    assert!(far(tail, count as f32) <= -129.7, "{tail}");
    assert!(out[2 * count + 12_800..].iter().all(|own| *own == 0.0));
}

#[test]
fn nodes_nobody_needs_go_away() {
    let mut graph = Graph::new(48_000.0, 1, QUANTUM);
    let wave = Arc::new(Wave::named(48_000.0, Form::Sine));
    for _ in 0..100 {
        let mut own = Oscillator::new(Arc::clone(&wave));
        own.schedule.start = Some(0.0);
        own.schedule.stop = Some(0.01);
        let source = graph.add(Node::new(own, 0, 1, vec![param(440.0), param(0.0)]));
        let gain = graph.add(Node::new(Gain, 1, 1, vec![param(0.5)]));
        graph.connect(source, 0, gain, Port::Input(0));
        graph.connect(gain, 0, gain, Port::Input(0));
        graph.connect(gain, 0, DESTINATION, Port::Input(0));
        graph.release(source);
        graph.release(gain);
    }
    assert_eq!(graph.len(), 202);
    let out = play(&mut graph, 1);
    assert!((out[1] - 50.0 * (440.0 / 48_000.0 * std::f32::consts::TAU).sin()).abs() < 1e-2);
    play(&mut graph, 128);
    assert_eq!(graph.len(), 2);
    assert_eq!(QUANTUM, 128);
}

#[test]
fn pieces_follow_each_other() {
    let samples: Vec<f32> = (0..400).map(|at| at as f32).collect();
    let mut graph = Graph::new(48_000.0, 1, 100);
    let mut player = Player::default();
    player.play(Clip {
        rate: 48_000.0,
        length: samples.len(),
        channels: vec![Arc::new(samples.clone())],
    });
    player.start(0.0, 0.0, None);
    let source = graph.add(Node::new(player, 0, 1, vec![param(1.0), param(0.0)]));
    graph.connect(source, 0, DESTINATION, Port::Input(0));
    let (sender, pieces) = std::sync::mpsc::channel();
    let engine = Engine::hasty(graph, move |news| {
        if let News::Rendered(lists) = news {
            let _ = sender.send(lists);
        }
    });
    let mut all = Vec::new();
    engine.start();
    for (until, count) in [(100, 100), (300, 200), (350, 50)] {
        assert!(engine.render(until, 1, count));
        let piece = pieces.recv_timeout(std::time::Duration::from_secs(5));
        all.extend(piece.expect("a piece comes").remove(0));
    }
    engine.close();
    assert_eq!(all, samples[..350]);
}
