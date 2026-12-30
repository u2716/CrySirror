// SPDX-License-Identifier: MPL-2.0
//! Commands of the third generation, also those that few games use.
use super::*;
use crate::bench::{Bench, plain, script};

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255; 3];

fn bench(head: &str, pages: &[(&str, &str)]) -> Bench {
    let library = Text::parse(
        "<Book=\"_system\">\n<Page=\"_init\">\n@Return\n<Page End>\n\
         <Page=\"_reload\">\nValueCtrl.ValueVar=%reloaded%\nValueCtrl.LeftValue=1\n@ValueCtrl\n@Return\n<Page End>\n\
         <Page=\"_timer\">\nValueCtrl.ValueVar=%timer%\nValueCtrl.LeftValue=1\n@ValueCtrl\n@Return\n<Page End>\n<Book End>\n",
    );
    let head = format!("ImageWidth=200\nImageHeight=100\n{head}");
    let files = [
        ("red.bmp", plain([40, 20], RED)),
        ("blue.bmp", plain([200, 100], BLUE)),
        ("pair.bmp", {
            let row: Vec<u8> = [RED.repeat(10), BLUE.repeat(10)].concat();
            bitmap([20, 10], &row.repeat(10))
        }),
        ("_keywait_char.png", plain([8, 4], [9; 3])),
    ];
    Bench::third(script(&head, pages), Some(library), &files)
}

#[test]
fn blocks_have_levels() {
    let lines = "if.Variable1=1\n@if\na=1\n@Move\n@If\n@else\n@endif\n@endif\n@rem\n@if\n@endif";
    let lines: Vec<String> = lines.lines().map(str::to_owned).collect();
    let own: Vec<(String, i32)> = commands(&lines).into_iter().map(|own| (own.name, own.level)).collect();
    let expect =
        [("if", 0), ("move", 1), ("if", 1), ("else", 1), ("endif", 1), ("endif", 0), ("rem", 0), ("if", 0), ("endif", 0)];
    assert_eq!(own, expect.map(|(name, level)| (name.to_owned(), level)));
    assert_eq!(commands(&lines)[1].values.0, [("a".to_owned(), "1".to_owned())]);
}

#[test]
fn values_are_calculated_and_compared() {
    let calc = |name: &str, a: &str, how: &str, b: &str| {
        format!("ValueCtrl.ValueVar=%{name}%\nValueCtrl.LeftValue={a}\nValueCtrl.Calc={how}\nValueCtrl.RightValue={b}\n@ValueCtrl\n")
    };
    let test = |kind: &str, a: &str, how: &str, b: &str, name: &str| {
        format!(
            "if.VariableType={kind}\nif.Variable1={a}\nif.Compare={how}\nif.Variable2={b}\n@if\n{}@else\n{}@endif\n",
            calc(name, "1", "", ""),
            calc(name, "2", "", "")
        )
    };
    let lines = [
        calc("a", "7", "Add", "$10"),
        calc("b", "%a%", "Mod", "5"),
        calc("c", "%a%", "Sub", "30"),
        calc("d", "%c%", "Mul", "%b%"),
        calc("e", "%a%", "Div", "2"),
        "StringCtrl.StringVar=$s$\nStringCtrl.Text=x%a%y\n@StringCtrl\n".into(),
        test("Value", "%a%", "Down", "22", "t1"),
        test("Value", "%a%", "UpEqual", "22", "t2"),
        test("String", "$s$", "in", "23", "t3"),
        test("String", "$s$", "Unequal", "x23y", "t4"),
        calc("f", "1", "Div", "0"),
        "@Wait".into(),
    ]
    .concat();
    let mut own = bench("", &[("1", &lines)]);
    own.pass(1);
    assert_eq!(own.told(), "debug: error report:\n ０で除算しました");
    let values = ["a", "b", "c", "d", "e", "t1", "t2", "t3", "t4", "f"].map(|name| own.value(name));
    assert_eq!(values, [23, 3, -7, -21, 11, 1, 2, 1, 2, 0]);
    assert_eq!(own.desk.vars.string("s"), "x23y");
}

#[test]
fn mistakes_are_told() {
    let mut own = bench("", &[("1", "@Return\n@Nothing\nif.Variable1=1\n@if\nMove.BookName=b\nMove.PageName=gone\n@Move")]);
    own.pass(1);
    assert!(own.told().starts_with("スタックアンダーフロー"));
    own.pass(1);
    assert!(own.told().contains("unknown command"));
    own.pass(1);
    assert!(own.told().starts_with("ブロック構文エラー"));
    own.pass(1);
    assert!(own.told().contains("「gone」ページ"));
    own.pass(1);
    assert!(own.machine.finished());
    let mut own = Bench::third(script("", &[("1", "@Wait")]), None, &[]);
    own.pass(1);
    assert!(own.told().contains("comicrt3.cml"));
}

#[test]
fn a_text_waits_for_a_key_and_for_time() {
    let lines = "MessageDraw.Text=ab<KEY>c<W3>d\n@MessageDraw\nValueCtrl.ValueVar=%x%\nValueCtrl.LeftValue=1\n@ValueCtrl\n@Wait";
    let mut own = bench("", &[("1", lines)]);
    own.pass(1);
    own.pass(100);
    // The sign is on the lowest row of the line.
    let sign = own.at([22, 18]);
    assert_eq!((own.machine.describe()["state"].clone(), sign), (json!("message"), [9; 3]));
    own.pass(10_000);
    own.key();
    own.pass(50);
    own.pass(200);
    assert_eq!(own.value("x"), 0);
    own.pass(150);
    own.pass(50);
    assert_eq!(own.value("x"), 1);
}

#[test]
fn pictures_are_put_on_layers() {
    let lines = "GraphicDraw.FileName=blue.bmp\n@GraphicDraw\n\
        GraphicDraw.FileName=red.bmp\nGraphicDraw.Layer=l\nGraphicDraw.Layer.Move=1\nGraphicDraw.Area.Left=10\n\
        GraphicDraw.Area.Top=5\n@GraphicDraw\n@Wait\n\
        Layer.Name=l\nLayer.Pos.Change=1\nLayer.Pos.Left=%x%\nLayer.Pos.Top=50\nLayer.Size.Change=1\n\
        Layer.Size.Width=5\nLayer.Size.Height=5\n@LayerCtrl\n";
    let head = "<Head End>\n<Head=\"LayerList\">\nLayerCount=2\nLayer.1.LayerName=l";
    let mut own = bench(head, &[("1", &(lines.to_owned() + "Wait.InputBreak=1\n@Wait"))]);
    own.desk.vars.set_value("x", 100);
    own.pass(1);
    assert_eq!([[9, 5], [10, 5], [49, 24], [50, 24]].map(|at| own.at(at)), [BLUE, RED, RED, BLUE]);
    let mut own = bench(head, &[("1", &lines.replace("@Wait\n", ""))]);
    own.desk.vars.set_value("x", 100);
    own.go(1, &Input::default());
    assert_eq!([[10, 5], [104, 54], [105, 54]].map(|at| own.at(at)), [BLUE, RED, BLUE]);
    let mut own = bench("", &[("1", "GraphicDraw.FileName=no.bmp\n@GraphicDraw\n@Wait")]);
    own.pass(1);
    assert!(own.told().starts_with("画像ファイル「no.bmp」"));
}

#[test]
fn an_effect_leads_from_the_old_screen_to_the_new_one() {
    for kind in ["Fadein", "LeftTo", "TopTo", "RndPanel", "Mosaic", "Wave", "Blind", "Square"] {
        let lines = format!(
            "GraphicDraw.FileName=blue.bmp\nGraphicDraw.EffectType={kind}\n@GraphicDraw\nValueCtrl.ValueVar=%x%\nValueCtrl.LeftValue=1\n@ValueCtrl\n@Wait"
        );
        let mut own = bench("", &[("1", &lines)]);
        own.pass(1);
        assert_eq!((own.machine.describe()["state"].clone(), own.value("x")), (json!("effect"), 0), "{kind}");
        own.scene();
        own.pass(60_000);
        assert_eq!((own.at([100, 50]), own.value("x")), (BLUE, 1), "{kind}");
    }
}

#[test]
fn old_games_draw_into_the_ground() {
    let lines = "GraphicDraw.FileName=blue.bmp\n@GraphicDraw\nGraphicDraw.FileName=red.bmp\nGraphicDraw.Layer.Move=1\n@GraphicDraw\n@Wait";
    let mut own = bench("LegacyMode=1", &[("1", lines)]);
    own.pass(1);
    assert_eq!((own.at([5, 5]), own.at([100, 50])), (RED, BLUE));
}

#[test]
fn a_choice_can_run_out_of_time() {
    let lines = "Select.Text1=one\nSelect.Page1=2\nSelect.Text2=\nSelect.Page2=2\nSelect.Text3=two\nSelect.Page3=3\n\
        Select.Area.Top=10\nSelect.Timeout=1\nSelect.Time=3000\n@Select\nValueCtrl.ValueVar=%x%\nValueCtrl.LeftValue=1\n@ValueCtrl\n@Wait";
    let second = "ValueCtrl.ValueVar=%x%\nValueCtrl.LeftValue=3\n@ValueCtrl\n@Wait";
    let pages = [("1", lines), ("2", "@Wait"), ("3", second)];
    let mut own = bench("", &pages);
    own.pass(1);
    assert_eq!((own.value("timer"), own.value("x")), (1, 0));
    own.pass(2000);
    assert_eq!(own.value("x"), 0);
    own.pass(1100);
    assert_eq!(own.value("x"), 1);
    let mut own = bench("", &pages);
    own.pass(1);
    own.click([50, 10 + 21 + 3]);
    assert_eq!(own.value("x"), 3);
}

#[test]
fn a_call_that_keeps_comes_back_to_the_wait() {
    let layer = |mode: &str| {
        format!(
            "DynamicLayer.Type=Image\nDynamicLayer.Image.FileName=pair.bmp\nDynamicLayer.Image.AnimeCount=2\n\
             DynamicLayer.Image.AnimeType=Repeat\nDynamicLayer.ActiveMode=Always\nDynamicLayer.Clickable.Mode=Opaque\n\
             DynamicLayer.Clickable.Move=Call\nDynamicLayer.Clickable.KeepExecuteMode={mode}\nDynamicLayer.Clickable.BookName=b\n\
             DynamicLayer.Clickable.PageName=2\n@DynamicLayer\nWait.InputBreak=1\nWait.TimeBreak=1\nWait.Time=5000\n@Wait\n\
             ValueCtrl.ValueVar=%x%\nValueCtrl.LeftValue=1\n@ValueCtrl\n@Wait"
        )
    };
    let count = "ValueCtrl.ValueVar=%n%\nValueCtrl.LeftValue=%n%\nValueCtrl.Calc=Add\nValueCtrl.RightValue=1\n@ValueCtrl\n@Return";
    let mut own = bench("", &[("1", &layer("1")), ("2", count)]);
    own.pass(1);
    assert_eq!(own.at([5, 5]), RED);
    own.pass(501);
    assert_eq!(own.at([5, 5]), BLUE);
    own.click([5, 5]);
    own.pass(1);
    assert_eq!((own.value("n"), own.value("x"), own.desk.cursor), (1, 0, cursor::NORMAL));
    own.pass(5000);
    assert_eq!(own.value("x"), 1);
    // Without it the wait is over.
    let mut own = bench("", &[("1", &layer("0")), ("2", count)]);
    own.pass(1);
    own.click([5, 5]);
    own.pass(1);
    assert_eq!((own.value("n"), own.value("x")), (1, 1));
}

#[test]
fn a_name_is_asked_for() {
    let mut own = bench("", &[("1", "StringInput.StringVar=$name$\nStringInput.Text=who\n@StringInput\n@Wait")]);
    own.desk.vars.set_string("name", "before".into());
    own.pass(1);
    assert_eq!(own.desk.questions[0].field.as_deref(), Some("before"));
    own.answer(0, Some("after"));
    assert_eq!((own.desk.vars.string("name"), own.machine.describe()["state"].clone()), ("after".into(), json!("wait")));
}

const SAVE: &str = "GraphicDraw.FileName=red.bmp\nGraphicDraw.Layer.Move=1\nGraphicDraw.Area.Left=20\n@GraphicDraw\n\
    ValueCtrl.ValueVar=%x%\nValueCtrl.LeftValue=5\n@ValueCtrl\nCall.BookName=b\nCall.PageName=save\n@Call\n\
    ValueCtrl.ValueVar=%back%\nValueCtrl.LeftValue=1\n@ValueCtrl\n@Wait";

fn saved(head: &str) -> Bench {
    let save = "SaveCtrl.Command=AutoSave\nSaveCtrl.FileName=c.svf\n@SaveCtrl\n@Return";
    let mut own = bench(head, &[("1", SAVE), ("save", save)]);
    own.pass(1);
    own
}
const LOAD: &str = "SaveCtrl.Command=AutoLoad\nSaveCtrl.FileName=c.svf\n@SaveCtrl\nValueCtrl.ValueVar=%x%\nValueCtrl.LeftValue=9\n@ValueCtrl\n@Wait";

#[test]
fn a_save_brings_everything_back() {
    let first = saved("BuildID=7");
    let file = first.desk.store.get("c.svf").unwrap().clone();
    let files = cm3_files(&file).unwrap();
    assert!(decode(&files["stack.info"]).contains("@StackBorder"));
    assert!(decode(&files["layer.info"]).contains("Layer.FileName=red.bmp"));
    let small = crysirror_image::decode_standard(&files["_smallimage.bmp"]).unwrap();
    assert_eq!((small.width, small.height, &small.rgba[10 * 4..10 * 4 + 3]), (80, 60, &RED[..]));

    let mut own = bench("BuildID=7\nStartPage=load", &[("1", SAVE), ("load", LOAD)]);
    own.desk.store.put("c.svf", file.to_vec());
    own.pass(1);
    assert_eq!((own.value("x"), own.value("back"), own.value("reloaded")), (5, 1, 1));
    assert_eq!([[19, 5], [20, 5], [60, 5]].map(|at| own.at(at)), [WHITE, RED, WHITE]);
}

#[test]
fn a_save_of_another_build_is_asked_about() {
    let file = saved("BuildID=7").desk.store.get("c.svf").unwrap().to_vec();
    for button in [0, 1] {
        let mut own = bench("BuildID=8\nStartPage=load", &[("1", SAVE), ("load", LOAD)]);
        own.desk.store.put("c.svf", file.clone());
        own.pass(1);
        assert!(own.desk.questions[0].message.starts_with("互換性のない"));
        own.answer(button, None);
        let loaded = (own.value("x"), own.value("back"), own.value("reloaded"));
        assert_eq!(loaded, if button == 1 { (5, 1, 1) } else { (9, 0, 0) });
        assert_eq!(own.at([25, 5]), if button == 1 { RED } else { WHITE });
    }
}

#[test]
fn values_are_kept_in_saves_and_in_settings() {
    let of = |command: &str, more: &str| format!("SaveCtrl.Command={command}\nSaveCtrl.FileName=v.svf\n{more}\n@SaveCtrl\n");
    let lines = [
        of("Create", ""),
        of("SaveValue", "SaveCtrl.Key=k\nSaveCtrl.Value=a%n%"),
        of("Close", ""),
        of("SaveValue", "SaveCtrl.Key=k\nSaveCtrl.Value=12"),
        of("Append", ""),
        of("SaveValue", "SaveCtrl.Key=l\nSaveCtrl.Value=2"),
        of("Close", ""),
        of("Open", ""),
        of("LoadValue", "SaveCtrl.Key=k\nSaveCtrl.Variable=$s$"),
        of("LoadValue", "SaveCtrl.Key=l\nSaveCtrl.Variable=%l%"),
        of("Close", ""),
        of("LoadValue", "SaveCtrl.Key=k\nSaveCtrl.Variable=%k%"),
        "System.Command=MusicVolume\nSystem.Volume=60\n@System\n".into(),
        of("LoadValue", "SaveCtrl.Key=k\nSaveCtrl.Variable=k"),
        "@Wait".into(),
    ]
    .concat();
    let mut own = bench("", &[("1", &lines)]);
    own.pass(1);
    assert_eq!((own.desk.vars.string("s"), own.value("l"), own.value("k")), ("a0".into(), 2, 12));
    assert_eq!((own.value("_musicvolume"), own.desk.sounds.volume(MUSIC)), (60, 60));
    assert!(own.told().contains("代入先の変数名が不正です"));
    let settings = decode(own.desk.store.get(SETTINGS).unwrap());
    assert!(settings.contains("k=12\r\n") && settings.contains("System.MusicVolume=60\r\n"));
}
