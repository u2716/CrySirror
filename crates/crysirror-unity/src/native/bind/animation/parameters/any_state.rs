// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{
    PPtr,
    animator::{Binding, Playback},
};

fn graph(allow_self: bool, mode: i64) -> Fields {
    use Field::{Array, Bool, Float, Int, Struct};
    let edge = |dest: i64, param: i64, duration: f64| {
        Struct(Fields(vec![
            ("m_DestinationState".into(), Int(dest)),
            ("m_CanTransitionToSelf".into(), Bool(allow_self)),
            ("m_OrderedInterruption".into(), Bool(true)),
            ("m_HasFixedDuration".into(), Bool(false)),
            ("m_TransitionDuration".into(), Float(duration)),
            ("m_TransitionOffset".into(), Float(0.125)),
            ("m_FullPathID".into(), Int(300 + param)),
            (
                "m_ConditionConstantArray".into(),
                Array(vec![Struct(Fields(vec![
                    ("m_EventID".into(), Int(param)),
                    ("m_ConditionMode".into(), Int(mode)),
                ]))]),
            ),
        ]))
    };
    let first = Struct(Fields(vec![(
        "m_TransitionConstantArray".into(),
        Array(vec![edge(1, 21, 0.)]),
    )]));
    let machine = Struct(Fields(vec![
        (
            "m_StateConstantArray".into(),
            Array(vec![
                first,
                Struct(Fields::default()),
                Struct(Fields::default()),
            ]),
        ),
        (
            "m_AnyStateTransitionConstantArray".into(),
            Array(vec![edge(0, 10, 0.), edge(1, 11, 0.5), edge(2, 12, 1.)]),
        ),
    ]));
    Fields(vec![(
        "m_Controller".into(),
        Struct(Fields(vec![
            ("m_StateMachineArray".into(), Array(vec![machine])),
            (
                "m_LayerArray".into(),
                Array(vec![Struct(Fields::default())]),
            ),
        ])),
    )])
}

#[test]
fn any_state_priority_and_self_filter_precede_trigger_consumption() -> anyhow::Result<()> {
    for allow in [true, false] {
        let f = graph(allow, 1);
        let ctl = Controller::decode(&f)?;
        let params = Values::new();
        let table = Table::decode(&f, &ctl, &params)?;
        let mut p = Playback::new(&ctl);
        let mut v = Scalars::from([10, 11, 12, 21].map(|i| (i, Scalar::Trigger(true))));
        table.evaluate(&params, &mut v, |test| {
            p.advance_if(&ctl, &|_| None, 0.1, test)
        });
        assert_eq!(p.state(0), Some(usize::from(!allow)));
        assert!(matches!(v[&21], Scalar::Trigger(true)));
        assert!(matches!(v[&12], Scalar::Trigger(true)));
        assert!(matches!(v[&10], Scalar::Trigger(b) if b != allow));
        assert!(matches!(v[&11], Scalar::Trigger(b) if b == allow));
        if !allow {
            let (edge, any) = p.transition(0).unwrap();
            assert!(any && !edge.fixed_duration);
            assert_eq!(edge.full_path_id, 311);
            assert_eq!(p.state_cursor(0, true), Some((1, 0.125)));
        }
    }
    let invalid = graph(false, 9);
    assert!(Table::decode(&invalid, &Controller::decode(&invalid)?, &Values::new()).is_err());
    Ok(())
}

#[test]
fn any_state_interruption_freezes_pose_and_obeys_order() -> anyhow::Result<()> {
    let f = graph(false, 1);
    let mut ctl = Controller::decode(&f)?;
    for (i, state) in ctl.layers[0].states.iter_mut().enumerate() {
        state.clip = Some(i);
    }
    let params = Values::new();
    let table = Table::decode(&f, &ctl, &params)?;
    let mut p = Playback::new(&ctl);
    let mut v = Scalars::from([(12, Scalar::Trigger(true))]);
    let sample = |_: usize, state: usize, _: Option<usize>, t: f32| {
        vec![(
            Binding {
                path: 0,
                attribute: 1,
                class_id: 4,
                script: PPtr {
                    file_id: 0,
                    path_id: 0,
                },
                pptr: false,
                custom: 0,
                curves: 3,
            },
            0,
            10. * state as f32 + t,
        )]
    };
    let tick = |p: &mut Playback, dt, v: &mut Scalars| {
        table.evaluate(&params, v, |test| {
            p.advance_without_conditions_on(&ctl, &|_| Some(2.), dt, &[], Some(&sample), test);
        });
    };
    let x = |p: &Playback| p.sample_layer(&ctl, 0, &|s, c, t| sample(0, s, c, t))[0].2;
    tick(&mut p, 0., &mut v);
    assert_eq!(p.fade(0), Some((0., 2.)));
    v.insert(11, Scalar::Trigger(true));
    tick(&mut p, 0.5, &mut v);
    assert_eq!(p.fade(0), Some((0., 1.)));
    let frozen = 0.75 * 0.5 + 0.25 * 20.75;
    assert_eq!(x(&p), frozen);
    v.insert(12, Scalar::Trigger(true));
    tick(&mut p, 0.5, &mut v);
    assert_eq!(x(&p), (frozen + 10.75) * 0.5);
    assert!(matches!(v[&12], Scalar::Trigger(true)));
    assert_eq!(p.state(0), Some(1));
    Ok(())
}

#[test]
fn any_state_layers_share_trigger_until_evaluation_finishes() -> anyhow::Result<()> {
    let mut f = graph(false, 1);
    let Field::Struct(machine) = &mut f.0[0].1 else {
        unreachable!()
    };
    let Field::Array(layers) = &mut machine.0[1].1 else {
        unreachable!()
    };
    layers.push(layers[0].clone());
    let ctl = Controller::decode(&f)?;
    let params = Values::new();
    let table = Table::decode(&f, &ctl, &params)?;
    for (key, dest) in [(12, 2), (21, 1)] {
        let mut p = Playback::new(&ctl);
        let mut v = Scalars::from([(key, Scalar::Trigger(true)), (10, Scalar::Trigger(true))]);
        table.evaluate(&params, &mut v, |test| {
            p.advance_if(&ctl, &|_| None, 0.1, test)
        });
        assert_eq!([p.state(0), p.state(1)], [Some(dest); 2]);
        assert!(matches!(v[&key], Scalar::Trigger(false)));
        assert!(matches!(v[&10], Scalar::Trigger(true)));
    }
    Ok(())
}

#[test]
fn any_state_next_state_interruption_retains_original_source() -> anyhow::Result<()> {
    let mut ctl = Controller::decode(&graph(false, 1))?;
    let layer = &mut ctl.layers[0];
    let mut interrupt = layer.any_state[2].clone();
    interrupt.interruption_source = 1;
    interrupt.ordered_interruption = false;
    layer.states[1].transitions.push(interrupt);
    layer.any_state[1].interruption_source = 2;
    for ordered in [true, false] {
        ctl.layers[0].any_state[1].ordered_interruption = ordered;
        let mut p = Playback::new(&ctl);
        let mut tick = |state, slot| {
            p.advance_without_conditions_on(
                &ctl,
                &|_| Some(1.),
                0.125,
                &[],
                Some(&|_, _, _, _| vec![]),
                &mut |_, s, t| state == s && slot == t,
            );
            [
                p.state_cursor(0, false).map(|v| v.0),
                p.state_cursor(0, true).map(|v| v.0),
            ]
        };
        assert_eq!(tick(None, 1), [Some(0), Some(1)]);
        if ordered {
            // AnyState precedes next-state edges. The active transition
            // terminates an ordered queue before the B -> C edge.
            assert_eq!(tick(Some(1), 0), [Some(0), Some(1)]);
        } else {
            assert_eq!(tick(Some(1), 0), [Some(0), Some(2)]);
            assert_eq!(tick(Some(0), 0), [Some(1), None]);
        }
    }
    Ok(())
}

#[test]
fn any_state_exit_carries_wall_time_across_different_state_speeds() -> anyhow::Result<()> {
    let mut ctl = Controller::decode(&graph(false, 1))?;
    let layer = &mut ctl.layers[0];
    layer.states[0].speed = 2.;
    layer.states[1].speed = 0.5;
    let edge = &mut layer.any_state[1];
    edge.has_exit_time = true;
    edge.exit_time = 0.5;
    edge.offset = 0.;
    edge.duration = 0.5;
    let run = |steps: &[f32]| {
        let mut p = Playback::new(&ctl);
        for &dt in steps {
            p.advance_if(&ctl, &|_| Some(1.), dt, &mut |_, s, t| {
                s.is_none() && t == 1
            });
        }
        p
    };
    let p = run(&[0.375]);
    assert_eq!(p, run(&[0.25, 0.125]));
    assert_eq!(p.state_cursor(0, true), Some((1, 0.0625)));
    assert_eq!(p.fade(0), Some((0.125, 0.5)));
    Ok(())
}

#[test]
fn any_state_script_crossfade_preserves_pose_and_adjusts_normalized_duration() -> anyhow::Result<()>
{
    use crate::animator::StateChange;
    let mut ctl = Controller::decode(&graph(false, 1))?;
    for (i, state) in ctl.layers[0].states.iter_mut().enumerate() {
        state.clip = Some(i);
        state.name_id = i as u32 + 1;
    }
    let mut p = Playback::new(&ctl);
    let fade = |hash| StateChange {
        hash,
        layer: 0,
        time: 0.,
        fixed_time: false,
        fade: Some((0.5, 0.)),
    };
    let pose = |_: usize, s: usize, _: Option<usize>, t: f32| {
        vec![(
            Binding {
                path: 1,
                attribute: 1,
                class_id: 4,
                script: PPtr {
                    file_id: 0,
                    path_id: 0,
                },
                pptr: false,
                custom: 0,
                curves: 3,
            },
            0,
            s as f32 * 10. + t,
        )]
    };
    let x = |p: &Playback| p.sample_layer(&ctl, 0, &|s, c, t| pose(0, s, c, t))[0].2;
    p.change_state_sampled(&ctl, &|_| Some(2.), fade(2), Some(&pose))?;
    p.advance(&ctl, &|_| Some(2.), 0.25);
    assert_eq!(x(&p), 2.75);
    p.advance(&ctl, &|_| Some(4.), 0.25);
    assert_eq!(p.fade(0), Some((0.75, 2.)));
    assert_eq!(x(&p), 4.25);
    p.change_state_sampled(&ctl, &|_| Some(4.), fade(3), Some(&pose))?;
    assert!(p.transition(0).unwrap().1);
    assert_eq!(x(&p), 4.25);
    p.advance(&ctl, &|_| Some(4.), 1.);
    assert_eq!(x(&p), (4.25 + 21.) * 0.5);
    Ok(())
}
