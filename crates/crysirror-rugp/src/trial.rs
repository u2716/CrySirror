// SPDX-License-Identifier: MPL-2.0
//! Sends messages to a small game that is made up here, for those that no
//! known script has.
use crate::{
    files::{Answer, Files, Halt},
    later::{self, cells::Cell},
    machine,
    model::{self, Command, Frame, Kind, Line, Object, Pointer, Script},
    third::{Message, Value},
    vars::Held,
    world::World,
};
use crysirror_core::{
    Error, Result,
    path::{Mount, VfsPath},
    service::{AssetReader, ClientStorage, FileSystem, HostServices},
    state::ClientId,
};
use crysirror_formats_arc::rugp::{Class, Refer, Style};
use crysirror_runtime::classic::{fonts::Fonts, store::Store};
use crysirror_tasks::TaskPool;
use std::sync::Arc;

/// How answers of messages that must not fail are taken.
fn fine(answer: Answer) {
    if let Err(own) = answer {
        panic!("{}", match own {
            Halt::Wait => "it waits".into(),
            Halt::Fail(error) => format!("{error:#}"),
        });
    }
}
const CLIENT: ClientId = ClientId(1);

struct Nowhere;
impl ClientStorage for Nowhere {
    fn read(&self, _: &VfsPath) -> Result<Vec<u8>> {
        Err(Error::NotFound)
    }
    fn write_atomic(&self, _: &VfsPath, _: &[u8]) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _: &VfsPath) -> Result<()> {
        Ok(())
    }
    fn open_asset(&self, _: &VfsPath) -> Result<Arc<dyn AssetReader>> {
        Err(Error::NotFound)
    }
    fn list(&self, _: Mount, _: &str) -> Result<Vec<String>> {
        Ok(vec![])
    }
}
struct Host;
impl FileSystem for Host {
    fn read(&mut self, _: ClientId, _: &VfsPath) -> Result<Vec<u8>> {
        Err(Error::NotFound)
    }
    fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> Result<()> {
        Ok(())
    }
}
impl HostServices for Host {
    fn submit(&mut self, _: ClientId, _: &[crysirror_core::state::Command]) -> Result<()> {
        Ok(())
    }
    fn now_ms(&self) -> u64 {
        0
    }
}

/// What leads to an object by its path.
fn link(path: &str) -> Pointer {
    let mut up = None;
    for name in path.split('/') {
        up = Some(Arc::new(Refer { class: Class::new("CRio", 1), name: name.into(), flags: 0, place: None, up, inner: Default::default() }));
    }
    up
}
fn files(objects: Vec<(&str, Object)>, style: Style) -> Files {
    let world = World::of(Arc::new(Nowhere), objects, style);
    Files::new(CLIENT, Arc::new(world), TaskPool::new("rugp-trial", 1, 4).unwrap())
}

/// The second version: a screen, one box in it, a script and some values.
fn second() -> machine::Machine {
    let frame = |kind, place: [i16; 4]| {
        Object::Frame(
            Frame {
                kind,
                style: 0,
                enabled: true,
                place,
                body: [0, 0, place[2], place[3]],
                text: String::new(),
                own: 0x10,
                clock: vec![],
                edges: None,
                gauge: None,
            }
            .into(),
        )
    };
    let say = |next| Line { command: Command::Say { place: None, text: "a".into(), voice: None }, next, flags: 0 };
    let objects = vec![
        ("Process", Object::Process { talk: None, start: link("game/start") }),
        ("BoxOcean", Object::Screen { boxes: vec![None, link("game/screen"), link("game/box")] }),
        ("game/screen", frame(Kind::Screen, [0, 0, 640, 480])),
        ("game/box", frame(Kind::Picture, [100, 50, 200, 100])),
        ("game/start", Object::Script(Script { lines: vec![say(1), say(2)], texts: 2 })),
        ("game/other", Object::Script(Script::default())),
        ("game/n", Object::Number(0)),
        ("game/m", Object::Number(5)),
        ("game/table", Object::Table(String::new())),
        ("game/reel", Object::Reel(vec![(100, None), (50, None)])),
        ("game/steps", Object::Sequence(vec![(10, [0, 0], None), (10, [5, 5], None)])),
        ("game/list", Object::List(vec![])),
    ];
    let files = files(objects, Style { schema: 0x20, hidden: false });
    machine::Machine::new(CLIENT, files, Fonts::new(None, None), Store::default(), 1000).unwrap()
}
fn tell(own: &mut machine::Machine, to: &str, name: &str, text: &str) -> Answer {
    // Objects are named by what lies under the project.
    let to = model::Value::Link(link(&format!("top/{to}")));
    own.send(&mut Host, &to, name, &model::Given { text: text.into(), instead: vec![] })
}
fn number(own: &machine::Machine, key: &str) -> i32 {
    own.vars.get(&own.world, key).unwrap().number()
}

/// The third version with a screen and a window.
fn third() -> later::machine::Machine {
    let objects = vec![("n", Object::Number(0)), ("m", Object::Number(0)), ("words", Object::Text("abc".into())), ("list", Object::List(vec![]))];
    let files = files(objects, Style { schema: 0x40, hidden: true });
    let boxes = ["place", "window"].map(str::to_owned);
    let mut own = later::machine::Machine::over(CLIENT, files, Fonts::new(None, None), Store::default(), 1000, "start".into(), boxes);
    for (key, cell) in [("n", Cell::Number(0)), ("m", Cell::Number(0)), ("words", Cell::Text("abc".into()))] {
        own.state.values.cells.insert(key.into(), cell);
    }
    own
}
fn ask(own: &mut later::machine::Machine, to: &str, name: &str, values: Vec<(&'static str, Value)>) -> Answer {
    own.send(&mut Host, &Value::Link(link(to)), &Message { name: name.into(), values }, &[])
}
fn value(own: &later::machine::Machine, key: &str) -> i32 {
    own.state.values.cells[key].number()
}
fn at(key: &str) -> Value {
    Value::Link(link(key))
}

#[test]
fn effects_and_flags_of_a_box() {
    let mut own = second();
    assert_eq!(own.stage.find("game/box"), Some(1));
    fine(tell(&mut own, "game/screen", "OM_StartLayerEffect", "識別子={3};"));
    assert_eq!(own.extra.effects, [3]);
    let sheet = own.stage.scene();
    assert!(!own.disturb(&sheet).is_empty());
    fine(tell(&mut own, "game/screen", "OM_StopLayerEffect", ""));
    assert!(own.disturb(&sheet).is_empty());
    fine(tell(&mut own, "game/box", "OM_RemoveFitImage", ""));
    assert_eq!(own.stage.boards[1].own & 0x10, 0);
}
#[test]
fn a_reel_ends_and_a_sequence_is_counted() {
    let mut own = second();
    fine(tell(&mut own, "game/box", "OM_LoadVramAnimation", "アニメ=\"game/reel\";"));
    fine(tell(&mut own, "game/box", "OM_ExecVramAnimation", "Ｘ座標={5};Ｙ座標={6};スタイル={0};"));
    assert!(matches!(own.wait, Some(machine::Wait::Reel(_))));
    for (now, runs) in [(1000, 1), (1149, 1), (1150, 0)] {
        own.now = now;
        own.turn_pages(&mut Host).unwrap();
        assert_eq!(own.extra.runs.len(), runs, "{now}");
    }
    fine(tell(&mut own, "game/steps", "OM_BeginSequenceThread", "繰返し回数={2};対象=\"game/box\";"));
    for (now, runs) in [(1150, 1), (1189, 1), (1190, 0)] {
        own.now = now;
        own.turn_pages(&mut Host).unwrap();
        assert_eq!(own.extra.runs.len(), runs, "{now}");
    }
    fine(tell(&mut own, "game/steps", "OM_BeginSequenceThread", "繰返し回数={-1};対象=\"game/box\";"));
    own.now = 90_000;
    own.turn_pages(&mut Host).unwrap();
    assert_eq!(own.extra.runs.len(), 1);
    fine(tell(&mut own, "game/steps", "OM_StopAllSequenceThread", ""));
    assert!(own.extra.runs.is_empty());
}
#[test]
fn a_script_saves_into_files_of_its_own() {
    let mut own = second();
    fine(tell(&mut own, "game", "OM_RequestLoadGame", "要求ユーザー=\"game/n\";ファイルパス名=\"a.uuc\";"));
    assert_eq!(number(&own, "game/n"), 2);
    own.set(Some(&"game/m".into()), Held::Number(7));
    fine(tell(&mut own, "game", "OM_RequestSaveGame", "要求ユーザー=\"game/n\";ファイルパス名=\"C:\\x\\a.uuc\";"));
    own.set(Some(&"game/m".into()), Held::Number(1));
    fine(tell(&mut own, "game", "OM_RequestLoadGame", "要求ユーザー=\"game/n\";ファイルパス名=\"a.uuc\";"));
    let Some(machine::Wait::Load(state)) = own.wait.take() else { panic!("nothing was loaded") };
    fine(own.restore(&mut Host, &state));
    assert_eq!((number(&own, "game/n"), number(&own, "game/m")), (1, 7));
}
#[test]
fn a_protected_save_stays() {
    let mut own = second();
    own.save_slot(3, "a".into()).unwrap();
    let first = own.face(3);
    fine(tell(&mut own, "game", "OM_ChangeUucPriority", "ファイル番号={3};重要度={1};"));
    own.save_slot(3, "b".into()).unwrap();
    fine(tell(&mut own, "game", "OM_DeleteUucFile", "ファイル番号={3};"));
    assert_eq!(own.face(3), first);
    fine(tell(&mut own, "game", "OM_ChangeUucPriority", "ファイル番号={3};重要度={0};"));
    fine(tell(&mut own, "game", "OM_DeleteUucFile", "ファイル番号={3};"));
    assert!(!own.has_slot(3));
}
#[test]
fn scripts_ask_what_was_read_and_what_is_pressed() {
    let mut own = second();
    fine(tell(&mut own, "game/start", "OM_SetMsgSeenFlag", "命令ＩＤ={9};"));
    assert!(own.seen["game/start"].contains(&9) && own.learned);
    own.input.press = true;
    for down in [1, 0] {
        fine(tell(&mut own, "game/box", "OM_GetAsyncKeyState", "指定キーコード={1};プッシュ状態=\"game/n\";"));
        assert_eq!(number(&own, "game/n"), down);
    }
    fine(tell(&mut own, "game", "OM_GetRandom", "最大値の指定と結果の格納先=\"game/m\";"));
    assert!((0..5).contains(&number(&own, "game/m")));
    let old = own.settings.seen;
    fine(tell(&mut own, "game", "OM_ChangeSetting_SeenMsgSkip", ""));
    assert_ne!(own.settings.seen, old);
    fine(tell(&mut own, "game", "OM_AnswerUserSelect", "選択内容=\"game/other\";"));
    assert_eq!(own.calls.last().unwrap().script, "game/other");
    fine(tell(&mut own, "game", "OM_KeyDown", "キーコード={13};"));
    assert!(tell(&mut own, "game", "OM_NoSuchThing", "").is_err());
}

#[test]
fn choices_of_the_third_version_without_pictures() {
    let mut own = third();
    let word = |text: &str| Value::Text(text.into());
    for text in ["left", "right"] {
        fine(ask(&mut own, "window", "OM_AddSelecter", vec![("項目文章", word(text)), ("選択肢ＩＤ", Value::Number(1))]));
    }
    fine(ask(&mut own, "window", "OM_ChangeSelecterStatus", vec![("選択肢指定子", word("#1")), ("付加スタイル", Value::Number(2)), ("除去スタイル", Value::Number(0))]));
    let picks: Vec<_> = own.state.boards["window"].controls.picks().map(|own| (own.text.clone(), own.flags & 2)).collect();
    assert_eq!(picks, [("1. left".into(), 0), ("2. right".into(), 2)]);
    fine(ask(&mut own, "window", "OM_SetUserSelectHistory", vec![("選択肢ＩＤ", word("q")), ("値", Value::Number(4))]));
    fine(ask(&mut own, "window", "OM_GetUserSelectHistory", vec![("選択肢ＩＤ", word("q")), ("初期値", Value::Number(9)), ("結果の識別値", at("n"))]));
    assert_eq!(value(&own, "n"), 4);
}
#[test]
fn texts_and_events_of_the_third_version() {
    let mut own = third();
    fine(ask(&mut own, "words", "OM_InsertChar", vec![("文字インデックス", Value::Number(1)), ("キャラクタコード", Value::Number(0x78))]));
    fine(ask(&mut own, "words", "OM_DeleteChar", vec![("文字インデックス", Value::Number(2)), ("削除文字数", Value::Number(9))]));
    assert_eq!(own.state.values.cells["words"], Cell::Text("ax".into()));
    fine(ask(&mut own, "", "OM_SetWaitingEventQueue2", vec![("イベントID", Value::Number(7)), ("イベントパラメータ1", Value::Number(3)), ("イベントパラメータ2", Value::Number(5))]));
    fine(ask(&mut own, "", "OM_WaitAnyEvent", vec![("イベントID", at("n")), ("イベント結果1", at("m"))]));
    assert_eq!((value(&own, "n"), value(&own, "m")), (7, 3));
    fine(ask(&mut own, "", "OM_WaitAnyEvent", vec![("イベントID", at("n"))]));
    assert_eq!(value(&own, "n"), -1);
}
#[test]
fn rooms_and_effects_of_the_third_version() {
    let mut own = third();
    fine(ask(&mut own, "hall", "OM_TWF_ExclusiveCommand", vec![("識別値", Value::Number(100)), ("データ", at("list"))]));
    assert_eq!(own.state.more.models["hall"].strips.len(), 13);
    fine(ask(&mut own, "hall", "OM_TWF_ExclusiveCommand2", vec![("特定コマンド値", Value::Number(1024)), ("データ", at("list"))]));
    assert_eq!(own.state.more.models["hall"].strips.len(), 13);
    fine(ask(&mut own, "place", "OM_StartLayerEffect", vec![("識別子", Value::Number(4))]));
    fine(ask(&mut own, "box", "OM_BodyScroll", vec![("水平距離", Value::Number(40)), ("垂直距離", Value::Number(0)), ("時間基", Value::Number(100)), ("同期属性", Value::Number(0))]));
    own.now += 50;
    own.go_on(&mut Host).unwrap();
    assert_eq!((own.state.more.effects.clone(), own.state.boards["box"].trim.scroll), (vec![4], [20, 0]));
    assert!(own.missing.is_empty(), "{:?}", own.missing);
}
