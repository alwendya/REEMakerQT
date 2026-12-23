use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use file_rename::*;
use tempfile::TempDir;

const NO_CONTROL: Control = Control { cancel: None, progress: None };

/// Un dossier de fichiers, dont chacun contient son nom de départ.
struct Bench {
    dir: TempDir,
    list: FileList,
}

impl Bench {
    fn new(names: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("docs")).unwrap();
        for name in names {
            let path = dir.path().join("docs").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, name).unwrap();
        }
        let mut list = FileList::default();
        let added = list.add(&[dir.path().join("docs")], true, &NO_CONTROL).unwrap();
        assert_eq!((added.count, added.errors.len()), (names.len(), 0));
        Self { dir, list }
    }

    fn docs(&self) -> std::path::PathBuf {
        self.dir.path().join("docs")
    }

    fn journal(&self) -> Journal {
        Journal::new(self.dir.path().join("journaux/ici"))
    }

    fn names(&self, steps: &[Step]) -> Vec<String> {
        preview(&self.list, steps).items.into_iter().map(|i| i.new_name).collect()
    }

    fn apply(&mut self, steps: &[Step]) -> Report {
        let p = preview(&self.list, steps);
        assert!(p.can_apply(), "{p:?}");
        let report = apply(&p, &self.journal(), &NO_CONTROL).unwrap();
        self.list.follow(&report);
        for r in &report.results {
            assert!(r.current.exists(), "{r:?}");
        }
        report
    }

    /// Nom actuel et nom de départ (le contenu) de chaque fichier.
    fn state(&self) -> BTreeMap<String, String> {
        read(&self.docs())
    }
}

fn read(dir: &Path) -> BTreeMap<String, String> {
    let entries = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).filter(|e| e.path().is_file());
    entries.map(|e| (e.file_name().into_string().unwrap(), fs::read_to_string(e.path()).unwrap())).collect()
}

fn list_of(names: &str) -> Vec<Step> {
    vec![Step { target: Target::Both, ..Step::new(Action::List { text: names.into() }) }]
}

fn format(template: &str) -> Step {
    Step::new(Action::Format { template: template.into(), counter: Counter::default() })
}

fn replace(find: &str, with: &str) -> Step {
    Step::new(Action::Replace { find: find.into(), with: with.into(), all: true, case_sensitive: false })
}

fn messages(p: &Preview) -> Vec<Option<(Severity, &str)>> {
    p.items.iter().map(|i| i.issue.as_ref().map(|i| (i.severity, i.message.as_str()))).collect()
}

#[test]
fn rules_apply_in_order_and_protect_the_extension() {
    let b = Bench::new(&["Scan_10.PDF", "Scan_2.PDF", "pdf notes.txt"]);
    // L'ordre naturel met Scan_2 avant Scan_10.
    let steps = [replace("pdf", "x"), Step::new(Action::Cleanup {
        spaces: true, underscores: true, accents: false, forbidden: true,
    }), format("{num} {nom} ({origine})")];
    let mut got = b.names(&steps);
    got.sort();
    assert_eq!(got, ["001 x notes (pdf notes).txt", "002 Scan 2 (Scan_2).PDF", "003 Scan 10 (Scan_10).PDF"]);

    let lower = Step { target: Target::Extension, ..Step::new(Action::Case { mode: CaseMode::Lower, keep_rest: false }) };
    let mut off = replace("Scan", "zzz");
    off.enabled = false;
    let p = preview(&b.list, &[lower, off]);
    assert_eq!(p.items[1].new_name, "Scan_2.pdf");
    // Seule la casse de l'extension change : pas d'avertissement.
    assert!(p.items[1].issue.is_none() && p.changed() == 2);
}

#[test]
fn extension_rule() {
    let b = Bench::new(&["a.txt", "sans"]);
    let ext = |extension: &str, append| [Step::new(Action::Extension { extension: extension.into(), append })];
    assert_eq!(b.names(&ext(".pdf", false)), ["a.pdf", "sans.pdf"]);
    assert_eq!(b.names(&ext("bak", true)), ["a.txt.bak", "sans.bak"]);
    assert_eq!(b.names(&ext("", false)), ["a", "sans"]);
    let p = preview(&b.list, &ext("pdf", false));
    assert_eq!(messages(&p)[0], Some((Severity::Warning, "L'extension change (.txt vers .pdf)")));
    assert!(p.can_apply());
}

#[test]
fn numbering_and_dates() {
    let mut b = Bench::new(&["a.txt", "b.txt", "s/c.txt", "s/d.txt"]);
    let counter = Counter { start: 10, step: 5, digits: 1, per_folder: true };
    let steps = [Step::new(Action::Format { template: "{dossier}{num}".into(), counter })];
    assert_eq!(b.names(&steps), ["docs10.txt", "docs15.txt", "s10.txt", "s15.txt"]);
    // Un fichier décoché ne compte pas.
    b.list.files[0].selected = false;
    assert_eq!(b.names(&steps), ["docs10.txt", "s10.txt", "s15.txt"]);
    b.list.files[1].modified = Some(LocalDateTime { year: 2026, month: 3, day: 9, hour: 8, minute: 5, second: 0 });
    assert_eq!(b.names(&[format("{date} {date:hhhmm} {{x}}")])[0], "2026-03-09 08h05 {x}.txt");
}

#[test]
fn photo_dates() {
    let mut b = Bench::new(&["sans.jpg"]);
    // JPEG réduit à ses métadonnées : IFD0, puis IFD Exif avec la date.
    let mut tiff = b"II*\0\x08\0\0\0".to_vec();
    tiff.extend([1, 0, 0x69, 0x87, 4, 0, 1, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0, 0]);
    tiff.extend([1, 0, 0x03, 0x90, 2, 0, 20, 0, 0, 0, 44, 0, 0, 0, 0, 0, 0, 0]);
    tiff.extend(b"2024:07:14 21:30:59\0");
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xE1, 0, (tiff.len() + 8) as u8];
    jpeg.extend(b"Exif\0\0");
    jpeg.extend(&tiff);
    fs::write(b.docs().join("photo.jpg"), &jpeg).unwrap();
    // Coupé n'importe où, le fichier ne fait rien planter.
    for end in 0..jpeg.len() {
        fs::write(b.docs().join("coupe.jpg"), &jpeg[..end]).unwrap();
        let mut list = FileList::default();
        list.add(&[b.docs().join("coupe.jpg")], false, &NO_CONTROL).unwrap();
        list.read_photo_dates(&NO_CONTROL);
    }
    b.list.add(&[b.docs().join("photo.jpg")], false, &NO_CONTROL).unwrap();
    let steps = [format("{photo:AAAAMMJJ_hhmmss}")];
    assert!(needs_photo_dates(&steps) && !needs_photo_dates(&[format("{date}")]));
    assert_eq!(preview(&b.list, &steps).errors(), 2);
    b.list.read_photo_dates(&NO_CONTROL);
    let p = preview(&b.list, &steps);
    assert_eq!(messages(&p)[0], Some((Severity::Error, "Pas de date de prise de vue dans ce fichier")));
    assert_eq!(p.items[1].new_name, "20240714_213059.jpg");
}

#[cfg(feature = "regex")]
#[test]
fn regular_expressions() {
    let b = Bench::new(&["22-12-2026 facture.pdf"]);
    let regex = |pattern: &str, with: &str| {
        [Step::new(Action::Regex { pattern: pattern.into(), with: with.into(), case_sensitive: true })]
    };
    assert_eq!(b.names(&regex(r"(\d+)-(\d+)-(\d+) (.*)", "$3$2$1_$4")), ["20261222_facture.pdf"]);
    let p = preview(&b.list, &regex("(", ""));
    assert!(p.notes[0].error && !p.can_apply(), "{p:?}");
}

#[test]
fn names_from_a_list() {
    let b = Bench::new(&["a.pdf", "b.pdf", "c.pdf"]);
    let steps = [Step::new(Action::List { text: "un.pdf\r\n\r\nM. Durand\r\n\r\n".into() })];
    assert_eq!(b.names(&steps), ["un.pdf", "b.pdf", "M. Durand.pdf"]);
    let short = [Step::new(Action::List { text: "un".into() })];
    let p = preview(&b.list, &short);
    assert_eq!(p.notes[0].message, "Noms dans la liste : 1, fichiers cochés : 3");
    assert!(p.can_apply() && p.changed() == 1);
}

#[test]
fn problems_are_reported_before_acting() {
    let mut b = Bench::new(&["a.txt", "b.txt", "c.txt"]);
    let p = preview(&b.list, &[format("même")]);
    assert_eq!(messages(&p), vec![Some((Severity::Error, "Plusieurs fichiers auraient ce nom")); 3]);
    assert!(apply(&p, &b.journal(), &NO_CONTROL).is_err());

    // Le fichier décoché garde sa place, même écrit autrement.
    b.list.files[2].selected = false;
    let p = preview(&b.list, &list_of("C.TXT\nd.txt"));
    assert_eq!(messages(&p)[0], Some((Severity::Error, "Un fichier porte déjà ce nom dans le dossier")));

    let p = preview(&b.list, &list_of("x:y.txt\nCON.txt"));
    assert_eq!(p.errors(), 2);
    let p = preview(&b.list, &[format(&"x".repeat(245))]);
    assert!(messages(&p)[0].unwrap().1.contains("ce nom") && p.errors() == 2);
    let p = preview(&b.list, &list_of(&format!("{}.txt", "x".repeat(245))));
    assert!(messages(&p)[0].unwrap().1.starts_with("Chemin trop long"), "{p:?}");
    let p = preview(&b.list, &[format("{nmo}")]);
    assert_eq!((p.notes[0].message.as_str(), p.can_apply()), ("Balise inconnue : {nmo}", false));
}

#[test]
fn swaps_shifts_and_case_then_undo() {
    let mut b = Bench::new(&["a", "b", "c", "d", "e", "f", "Été.TXT"]);
    let before = b.state();
    // Échange a-b, suite c vers d vers e vers g, casse seule.
    let new = ["b", "a", "d", "e", "g", "f", "été.txt"];
    let report = b.apply(&list_of(&new.join("\n")));
    assert_eq!((report.renamed(), report.failed()), (6, 0));
    let after = b.state();
    for (old, new) in ["a", "b", "c", "d", "e", "f", "Été.TXT"].iter().zip(new) {
        assert_eq!(after[new], *old);
    }
    assert_eq!(after.len(), 7);
    let names: Vec<_> = b.list.files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, new);

    let batch = b.journal().last().unwrap();
    assert_eq!(batch.count, 6);
    assert!(batch.when.is_some());
    let report = b.journal().undo(&batch, &NO_CONTROL).unwrap();
    assert_eq!(report.failed(), 0);
    b.list.follow(&report);
    assert_eq!(b.state(), before);
    assert!(b.journal().last().is_none());
    assert!(b.list.files.iter().any(|f| f.name == "Été.TXT"));
}

#[test]
fn folder_changed_after_the_preview() {
    let b = Bench::new(&["a.txt", "b.txt"]);
    let p = preview(&b.list, &list_of("x.txt\ny.txt"));
    fs::write(b.docs().join("Y.txt"), "nouveau").unwrap();
    fs::remove_file(b.docs().join("a.txt")).unwrap();
    let before = b.state();
    let error = apply(&p, &b.journal(), &NO_CONTROL).unwrap_err().0;
    assert!(error.contains("« a.txt » est introuvable") && error.contains("« y.txt » existe maintenant"), "{error}");
    assert_eq!(b.state(), before);
    assert!(b.journal().last().is_none());
}

#[test]
fn undo_never_overwrites_and_can_be_retried() {
    let mut b = Bench::new(&["a", "b"]);
    b.apply(&list_of("x\ny"));
    fs::write(b.docs().join("a"), "nouveau").unwrap();
    let batch = b.journal().last().unwrap();
    let report = b.journal().undo(&batch, &NO_CONTROL).unwrap();
    assert_eq!((report.renamed(), report.failed()), (1, 1));
    assert_eq!(b.state(), BTreeMap::from([("a", "nouveau"), ("b", "b"), ("x", "a")].map(|(k, v)| (k.into(), v.into()))));
    let batch = b.journal().last().unwrap();
    assert_eq!(batch.count, 1);
    fs::remove_file(b.docs().join("a")).unwrap();
    assert_eq!(b.journal().undo(&batch, &NO_CONTROL).unwrap().failed(), 0);
    assert_eq!(b.state()["a"], "a");
    assert!(b.journal().last().is_none());
}

#[test]
fn batches_undo_from_the_latest() {
    let mut b = Bench::new(&["a"]);
    for name in ["b", "c", "d"] {
        b.apply(&list_of(name));
    }
    for name in ["c", "b", "a"] {
        let batch = b.journal().last().unwrap();
        b.journal().undo(&batch, &NO_CONTROL).unwrap();
        assert_eq!(b.state().keys().collect::<Vec<_>>(), [name]);
    }
    assert!(b.journal().last().is_none());
}

#[test]
fn stopping_keeps_what_is_done_undoable() {
    let names: Vec<String> = (0..20).map(|i| format!("f{i}")).collect();
    let b = Bench::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let before = b.state();
    let cancel = AtomicBool::new(false);
    let stop = |p: Progress| {
        if p.done == 5 {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let control = Control { cancel: Some(&cancel), progress: Some(&stop) };
    let report = apply(&preview(&b.list, &[format("g{num}")]), &b.journal(), &control).unwrap();
    assert_eq!((report.renamed(), report.failed()), (5, 15));
    let batch = b.journal().last().unwrap();
    assert_eq!(batch.count, 5);
    b.journal().undo(&batch, &NO_CONTROL).unwrap();
    assert_eq!(b.state(), before);
}

#[test]
fn unwritable_journal_refuses_the_batch() {
    let b = Bench::new(&["a"]);
    let journal = Journal::new(b.docs().join("a").join("impossible"));
    assert!(apply(&preview(&b.list, &list_of("b")), &journal, &NO_CONTROL).is_err());
    assert!(b.state().contains_key("a"));
}

/// Lots tirés au hasard : aucun contenu perdu, noms voulus obtenus, retour exact.
#[test]
fn random_batches() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut random = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut applied = 0;
    for _ in 0..300 {
        let count = 2 + random(7);
        let names: Vec<String> = (0..count).map(|i| format!("n{i}")).collect();
        let mut b = Bench::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
        // Permutation de noms pris dans une réserve un peu plus grande.
        let mut pool: Vec<String> =
            (0..count + random(3)).map(|i| if random(3) == 0 { format!("N{i}") } else { format!("n{i}") }).collect();
        for i in (1..pool.len()).rev() {
            pool.swap(i, random(i + 1));
        }
        for i in 0..count {
            b.list.files[i].selected = random(8) != 0;
        }
        let before = b.state();
        let p = preview(&b.list, &list_of(&pool.join("\n")));
        if !p.can_apply() {
            assert!(p.changed() == 0 || p.errors() > 0);
            continue;
        }
        applied += 1;
        let report = apply(&p, &b.journal(), &NO_CONTROL).unwrap();
        assert_eq!(report.failed(), 0, "{report:?}");
        let after = b.state();
        assert_eq!(after.len(), count);
        for item in &p.items {
            assert_eq!(after.get(&item.new_name), Some(&item.old_name), "{after:?} {report:?}");
        }
        let batch = b.journal().last().unwrap();
        assert_eq!(b.journal().undo(&batch, &NO_CONTROL).unwrap().failed(), 0);
        assert_eq!(b.state(), before);
    }
    assert!(applied > 80, "{applied}");
}

#[test]
fn preview_is_fast_enough_to_type() {
    let names: Vec<String> = (0..5000).map(|i| format!("Rapport d'activité {i}.pdf")).collect();
    let b = Bench::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let steps = [replace("ACTIVITÉ", "x"), format("{num} {nom} {date}")];
    let start = std::time::Instant::now();
    assert_eq!(preview(&b.list, &steps).changed(), 5000);
    println!("5000 fichiers : {:?}", start.elapsed());
}

/// Un fichier ouvert par un autre programme, comme dans Word.
#[cfg(windows)]
#[test]
fn locked_file_in_a_swap() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut b = Bench::new(&["a", "b", "c", "d"]);
    let before = b.state();
    let lock = fs::OpenOptions::new().read(true).share_mode(1).open(b.docs().join("b")).unwrap();
    let report = b.apply(&list_of("b\na\nd\nz"));
    drop(lock);
    assert_eq!((report.renamed(), report.failed()), (2, 2), "{report:?}");
    assert_eq!(report.results[1].error.as_deref(), Some("Fichier ouvert dans un autre programme"));
    let state = b.state();
    assert_eq!((state["a"].as_str(), state["b"].as_str(), state["d"].as_str(), state["z"].as_str()), ("a", "b", "c", "d"));
    let batch = b.journal().last().unwrap();
    b.journal().undo(&batch, &NO_CONTROL).unwrap();
    assert_eq!(b.state(), before);
}

/// Un chemin de plus de 260 caractères se renomme aussi.
#[cfg(windows)]
#[test]
fn long_paths() {
    let deep = format!("{}/{}/a.txt", "x".repeat(120), "y".repeat(120));
    let mut b = Bench::new(&[&deep]);
    let p = preview(&b.list, &list_of("b.txt"));
    assert_eq!(p.items[0].issue.as_ref().unwrap().severity, Severity::Warning);
    let report = b.apply(&list_of("b.txt"));
    assert_eq!(report.failed(), 0, "{report:?}");
}

/// Les images par lots passent par `Template` : même résultat que la règle de l'onglet Renommer.
#[test]
fn template_matches_the_format_rule() {
    let dir = tempfile::tempdir().unwrap();
    let mut paths = Vec::new();
    for name in ["x/a.jpg", "x/b.jpg", "y/c.jpg"] {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, name).unwrap();
        paths.push(path);
    }
    let mut list = FileList::default();
    list.add(&paths, false, &Control::default()).unwrap();
    for per_folder in [false, true] {
        let counter = Counter { start: 5, step: 10, digits: 2, per_folder };
        let template = "{dossier}_{num}_{nom}.{ext} {date}".to_string();
        let stems = Template::parse(&template).unwrap().stems(&list.files.iter().collect::<Vec<_>>(), &counter);
        let shown = preview(&list, &[Step::new(Action::Format { template, counter })]);
        for (stem, item) in stems.iter().zip(&shown.items) {
            assert_eq!(format!("{}.jpg", stem.as_ref().unwrap()), item.new_name);
        }
    }
    assert!(Template::parse("{inconnu}").is_err());
}
