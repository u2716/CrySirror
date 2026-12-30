// SPDX-License-Identifier: MPL-2.0
//! Commands of the first two generations that few games use.
use super::*;
use crate::bench::{Bench, plain, script};

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

fn bench(head: &str, pages: &[(&str, &str)]) -> Bench {
    let files = [("red.bmp", plain([40, 20], RED)), ("blue.bmp", plain([200, 100], BLUE))];
    let (head, more) = head.split_once("<Head End>").unwrap_or((head, ""));
    let head = format!("ImageWidth=200\nImageHeight=100\n{head}<Head End>\n<Head=\"ValueFlag\">\nx=0\ny=0\nz=0{more}");
    Bench::second(script(&head, pages), &files)
}

#[test]
fn a_command_can_run_out_of_time() {
    let lines = "SelectDlg \"one\",\"2\",\"two\",\"3\",\"/TIME:4\"\nValueCtrl \"%x%\",1,\"1\",\"0\"\nMouseClick 0";
    let pages = [("1", lines), ("2", "MouseClick 0"), ("3", "ValueCtrl \"%x%\",1,\"3\",\"0\"\nMouseClick 0")];
    let mut own = bench("", &pages);
    own.pass(1);
    own.pass(1000);
    let before = own.value("x");
    // A quarter of the round is gone. It stands in its own small window.
    let arts = own.scene().arts;
    let round = &arts.last().unwrap().paint;
    assert_eq!(round["kind"], "snapshot");
    assert!(round["layers"].as_array().unwrap().iter().any(|own| own["paint"]["color"] == json!([255, 0, 0, 255])));
    own.pass(4000);
    own.pass(1);
    assert_eq!((before, own.value("x")), (0, 1));
}

#[test]
fn windows_show_beside_the_main_one() {
    let head = "<Head End>\n<Head End>\n<Head=\"UserWindow1\">\nImageWidth=50\nImageHeight=30\nRelativeToMainX=10\nRelativeToMainY=10";
    let lines = "Graphic \"blue.bmp\",0,0,0,1,\"\"\nWindowShow 1,\"/WIN:3\"\nGraphic \"red.bmp\",0,0,0,1,\"\",\"/WIN:3\"\nMouseClick 0\nWindowShow 0,\"/WIN:3\"\nMouseClick 0";
    let mut own = bench(head, &[("1", lines)]);
    own.pass(1);
    let inner = [10 + BORDER, 10 + BORDER + CAPTION];
    let canvas = own.machine.canvas();
    assert_eq!(canvas, [200, 100]);
    assert_eq!((own.at(inner), own.at([inner[0], inner[1] - 5]), own.at([190, 90])), (RED, [10, 36, 106], BLUE));
    own.click([1, 1]);
    assert_eq!(own.at(inner), BLUE);
}

#[test]
fn every_effect_ends_with_the_new_picture() {
    for kind in EFFECTS {
        let lines = format!("Graphic \"blue.bmp\",0,0,0,1,\"{kind}\"\nValueCtrl \"%x%\",1,\"1\",\"0\"\nMouseClick 0");
        let mut own = bench("", &[("1", &lines)]);
        own.pass(1);
        assert_eq!((own.machine.describe()["state"].clone(), own.value("x")), (json!("effect"), 0), "{kind}");
        own.scene();
        own.pass(60_000);
        assert_eq!((own.at([100, 50]), own.value("x")), (BLUE, 1), "{kind}");
    }
}

#[test]
fn a_game_is_saved_and_loaded() {
    let lines = "Graphic \"red.bmp\",0,0,0,1,\"\",\"/POS:20,0,59,19\"\nValueCtrl \"%x%\",1,\"5\",\"0\"\nSystem \"AllDataSave\",\"SaveData0\"\nMouseClick 0\nGraphic \"blue.bmp\",0,0,0,1,\"\"\nValueCtrl \"%x%\",1,\"6\",\"0\"\nMouseClick 0\nSystem \"AllDataLoad\",\"SaveData0\"";
    let mut own = bench("", &[("1", lines)]);
    own.pass(1);
    own.click([1, 1]);
    assert_eq!((own.value("x"), own.at([25, 5])), (6, BLUE));
    own.click([1, 1]);
    own.pass(1);
    assert_eq!((own.value("x"), own.at([25, 5]), own.at([100, 50])), (5, RED, [255; 3]));
}

#[test]
fn calls_return_and_mistakes_are_told() {
    let lines = "System \"Call\",\"b\",\"2\"\nValueCtrl \"%y%\",3,\"%x%\",\"4\"\nValueCtrl \"%z%\",4,\"1\",\"0\"\nMouseClick 0";
    let mut own = bench("", &[("1", lines), ("2", "ValueCtrl \"%x%\",1,\"5\",\"0\"\nSystem \"Return\"")]);
    own.pass(1);
    own.pass(1);
    assert_eq!((own.value("x"), own.value("y")), (5, 20));
    assert!(own.told().starts_with("０で除算しました"));
    let mut own = bench("", &[("1", "System \"Return\"\nMouseClick 0")]);
    own.pass(1);
    assert!(own.told().starts_with("スタックアンダーフロー"));
}
