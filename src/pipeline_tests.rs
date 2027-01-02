//! End-to-end tests: scan -> match -> plan -> apply -> rescan -> undo.

use crate::app::{auto_map_absolute, renumber_sequential};
use crate::metadata::SearchResult;
use crate::model::*;
use crate::rename::{self, OpKind};
use crate::scan;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn tmp_dir(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("kurator_test_{}_{}_{}", name, std::process::id(), n));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn touch(path: &Path) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(path, b"x").unwrap();
}

fn test_settings() -> Settings {
    Settings {
        min_video_mb: 0,
        ..Settings::default()
    }
}

fn build_demo_tree(root: &Path) -> PathBuf {
    let r = root.join("library");
    touch(&r.join("Show.Name.S01.720p/Show.Name.S01E01.720p.mkv"));
    touch(&r.join("Show.Name.S01.720p/Show.Name.S01E02.720p.mkv"));
    touch(&r.join("Show.Name.S01.720p/Show.Name.S01E02.720p.en.srt"));
    touch(&r.join("[SubsPlease] Anime Title - 01 (1080p).mkv"));
    touch(&r.join("[SubsPlease] Anime Title - 02 (1080p) [ABCD1234].mkv"));
    touch(&r.join("Movies/Spirited.Away.2001.1080p.mkv"));
    touch(&r.join("Movies/Your.Name.2016.1080p.mkv"));
    touch(&r.join("Loose Show/Season 1/Loose.Show.S01E01.mkv"));
    touch(&r.join("Loose Show/Season 2/Loose.Show.S02E01.mkv"));
    // Decoys that must be ignored.
    touch(&r.join("Show.Name.S01.720p/Sample/sample.mkv"));
    touch(&r.join("Show.Name.S01.720p/random.txt"));
    r
}

// (helper returns the library root)

#[test]
fn scan_groups_shows_and_splits_movie_folders() {
    let base = tmp_dir("scan");
    let root = build_demo_tree(&base);
    let shows = scan::scan_library(&[root.clone()], &test_settings());
    assert_eq!(
        shows.len(),
        5,
        "shows: {:?}",
        shows.iter().map(|s| (&s.guess_title, s.files.len())).collect::<Vec<_>>()
    );

    let sn = shows.iter().find(|s| s.guess_title == "Show Name").unwrap();
    assert_eq!(sn.files.len(), 2);
    assert_eq!(sn.kind, MediaKind::Tv);
    assert_eq!(sn.files[0].season, Some(1));
    assert_eq!(sn.files[0].episode, Some(1));
    assert_eq!(sn.files[1].companions.len(), 1);
    assert_eq!(sn.dir, root.join("Show.Name.S01.720p"));

    let anime = shows.iter().find(|s| s.guess_title == "Anime Title").unwrap();
    assert_eq!(anime.kind, MediaKind::Anime);
    assert!(anime.container);
    assert_eq!(anime.files[1].parsed.episode, Some(2));
    assert!(anime.files[1].season.is_none(), "absolute numbering waits for a match");

    let movies: Vec<_> = shows.iter().filter(|s| s.dir == root.join("Movies")).collect();
    assert_eq!(movies.len(), 2);
    assert!(movies.iter().all(|m| m.container && m.kind == MediaKind::Movie));
    assert!(movies.iter().any(|m| m.guess_title == "Spirited Away" && m.guess_year == Some(2001)));
    assert!(movies.iter().any(|m| m.guess_title == "Your Name" && m.guess_year == Some(2016)));

    let loose = shows.iter().find(|s| s.guess_title == "Loose Show").unwrap();
    assert_eq!(loose.files.len(), 2);
    assert_eq!(loose.seasons(), vec![1, 2]);
    assert!(!loose.container);
    assert_eq!(loose.dir, root.join("Loose Show"));

    let _ = fs::remove_dir_all(&base);
}

fn demo_match() -> MatchInfo {
    MatchInfo {
        provider: Provider::Tvmaze,
        remote_id: 42,
        name: "Show Name".into(),
        year: Some(2010),
        overview: String::new(),
        kind: MediaKind::Tv,
        episodes: vec![
            MetaEpisode { season: 1, number: 1, title: "Pilot".into(), ..Default::default() },
            MetaEpisode { season: 1, number: 2, title: "Second".into(), ..Default::default() },
            MetaEpisode { season: 1, number: 3, title: "Third".into(), ..Default::default() },
        ],
        total_episodes: Some(3),
        tvdb_id: None,
        tmdb_id: None,
        imdb_id: None,
        poster_url: None,
        rating: None,
        rating_source: None,
        rating_votes: None,
        genres: Vec::new(),
        studios: Vec::new(),
        status: None,
        runtime: None,
        season_label: None,
        source: None,
        mal_id: None,
        mal_url: None,
        anilist_id: None,
        page_url: None,
    }
}

#[test]
fn plan_apply_rescan_undo_roundtrip() {
    let base = tmp_dir("roundtrip");
    let root = build_demo_tree(&base);
    let mut lib = Library::default();
    lib.roots.push(root.clone());
    lib.settings = test_settings();
    let shows = scan::scan_library(&[root.clone()], &lib.settings);
    scan::merge_scan(&mut lib, shows);
    assert_eq!(lib.shows.len(), 5);

    // Match "Show Name" to metadata.
    let id = lib.shows.iter().find(|s| s.guess_title == "Show Name").unwrap().id;
    {
        let s = lib.show_mut(id).unwrap();
        s.matched = Some(demo_match());
    }
    // A folder named "Anime Title (2020)" would give the year; here it is loose at the root.
    let ids: Vec<Id> = lib.shows.iter().map(|s| s.id).collect();
    let plan = rename::build_plan(&lib, &ids);
    assert!(plan.skipped.is_empty(), "skipped: {:?}", plan.skipped);
    assert_eq!(plan.ops.len(), 9, "ops: {:?}", plan.ops.iter().map(|o| (&o.from, &o.to)).collect::<Vec<_>>());

    let show_ops: Vec<_> = plan.ops.iter().filter(|o| o.show_id == id).collect();
    assert_eq!(show_ops.len(), 3);
    assert!(show_ops
        .iter()
        .any(|o| o.to == root.join("Show Name (2010)/Season 01/Show Name - S01E01 - Pilot.mkv")));
    assert!(show_ops.iter().any(|o| o.kind == OpKind::Companion
        && o.to.file_name().unwrap().to_string_lossy() == "Show Name - S01E02 - Second.en.srt"));
    assert!(plan
        .ops
        .iter()
        .any(|o| o.to == root.join("Movies/Spirited Away (2001)/Spirited Away (2001).mkv")));
    assert!(plan
        .ops
        .iter()
        .any(|o| o.to == root.join("Movies/Your Name (2016)/Your Name (2016).mkv")));
    assert!(plan
        .ops
        .iter()
        .any(|o| o.to == root.join("Anime Title/Season 01/Anime Title - S01E01.mkv")));
    assert!(plan
        .ops
        .iter()
        .any(|o| o.to == root.join("Loose Show/Season 02/Loose Show - S02E01.mkv")));
    assert!(plan.ops.iter().all(|o| o.conflict.is_none()));

    // --- Apply ------------------------------------------------------------
    let batch = rename::apply_plan(&mut lib, &plan.ops).unwrap();
    assert_eq!(batch.ops.len(), 9);
    assert!(root.join("Show Name (2010)/Season 01/Show Name - S01E01 - Pilot.mkv").exists());
    assert!(root.join("Show Name (2010)/Season 01/Show Name - S01E02 - Second.mkv").exists());
    assert!(root.join("Show Name (2010)/Season 01/Show Name - S01E02 - Second.en.srt").exists());
    assert!(!root.join("Show.Name.S01.720p/Show.Name.S01E01.720p.mkv").exists());
    assert!(!root.join("Show.Name.S01.720p/Show.Name.S01E02.720p.mkv").exists());
    assert!(root.join("Movies/Your Name (2016)/Your Name (2016).mkv").exists());
    assert!(!root.join("Movies/Your Name (2016).mkv").exists());
    assert!(root.join("Anime Title/Season 01/Anime Title - S01E02.mkv").exists());
    assert!(root.join("Loose Show/Season 01/Loose Show - S01E01.mkv").exists());
    assert!(!root.join("Loose Show/Season 1").exists());
    assert!(!root.join("Loose Show/Season 2").exists());
    // Decoys are untouched.
    assert!(root.join("Show.Name.S01.720p/Sample/sample.mkv").exists());

    let s = lib.show(id).unwrap();
    assert_eq!(s.dir, root.join("Show Name (2010)"));
    assert!(!s.container);
    assert_eq!(
        s.files[0].path,
        root.join("Show Name (2010)/Season 01/Show Name - S01E01 - Pilot.mkv")
    );
    assert_eq!(s.files[0].companions.len(), 0);
    assert_eq!(
        s.files[1].companions[0],
        root.join("Show Name (2010)/Season 01/Show Name - S01E02 - Second.en.srt")
    );

    // A second preview must find nothing left to do.
    let plan2 = rename::build_plan(&lib, &ids);
    assert!(
        plan2.ops.is_empty(),
        "unexpected ops after apply: {:?}",
        plan2.ops.iter().map(|o| (&o.from, &o.to)).collect::<Vec<_>>()
    );

    // --- Undo -------------------------------------------------------------
    let msg = rename::undo_last(&mut lib).unwrap();
    assert!(msg.contains("Undid 9"), "{msg}");
    assert!(root.join("Show.Name.S01.720p/Show.Name.S01E01.720p.mkv").exists());
    assert!(root.join("Show.Name.S01.720p/Show.Name.S01E02.720p.en.srt").exists());
    assert!(!root.join("Show Name (2010)").exists());
    assert!(root.join("Movies/Spirited.Away.2001.1080p.mkv").exists());
    assert!(!root.join("Movies/Spirited Away (2001)").exists());
    assert!(root.join("Loose Show/Season 1/Loose.Show.S01E01.mkv").exists());
    assert!(root.join("Loose Show/Season 2/Loose.Show.S02E01.mkv").exists());
    assert!(!root.join("Loose Show/Season 01").exists());
    assert!(!root.join("Loose Show/Season 02").exists());
    assert!(root.join("Show.Name.S01.720p/Sample/sample.mkv").exists());

    let s = lib.show(id).unwrap();
    assert_eq!(s.dir, root.join("Show.Name.S01.720p"));
    assert_eq!(s.files[0].path, root.join("Show.Name.S01.720p/Show.Name.S01E01.720p.mkv"));
    assert_eq!(s.files[1].companions[0], root.join("Show.Name.S01.720p/Show.Name.S01E02.720p.en.srt"));
    let movie = lib.shows.iter().find(|s| s.guess_title == "Spirited Away").unwrap();
    assert!(movie.container);
    assert_eq!(movie.dir, root.join("Movies"));
    assert!(movie.files[0].path.ends_with("Movies/Spirited.Away.2001.1080p.mkv"));
    let anime = lib.shows.iter().find(|s| s.guess_title == "Anime Title").unwrap();
    assert!(anime.container);
    assert_eq!(anime.files[0].path, root.join("[SubsPlease] Anime Title - 01 (1080p).mkv"));

    // Planning again after undo gives the same 9 renames.
    let plan3 = rename::build_plan(&lib, &ids);
    assert_eq!(plan3.ops.len(), 9);

    // --- Apply again + rescan keeps ids, matches and manual edits ---------
    rename::apply_plan(&mut lib, &plan3.ops).unwrap();
    let rescan = scan::scan_library(&lib.roots, &lib.settings);
    scan::merge_scan(&mut lib, rescan);
    let s = lib.show(id).expect("show keeps its id after rescan");
    assert!(s.matched.is_some(), "match survives rescan");
    assert_eq!(s.files.len(), 2);
    assert_eq!(s.dir, root.join("Show Name (2010)"));
    assert_eq!(lib.shows.len(), 5, "5 items after rescan: {:?}", lib.shows.iter().map(|s| &s.guess_title).collect::<Vec<_>>());
    assert!(!rename::show_needs_cleanup(&lib, id), "renamed show is clean after rescan");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn duplicate_targets_are_flagged_as_conflicts() {
    let base = tmp_dir("conflict");
    let root = base.join("library");
    touch(&root.join("Show/Show.S01E01.mkv"));
    touch(&root.join("Show/Show - S01E01.mkv"));
    // An existing file already occupies another target.
    touch(&root.join("Other/Other S01E01.mkv"));
    fs::create_dir_all(root.join("Other (2020)/Season 01")).unwrap();
    touch(&root.join("Other (2020)/Season 01/Other - S01E01.mkv"));

    let mut lib = Library::default();
    lib.roots.push(root.clone());
    lib.settings = test_settings();
    let shows = scan::scan_library(&[root.clone()], &lib.settings);
    scan::merge_scan(&mut lib, shows);
    let ids: Vec<Id> = lib.shows.iter().map(|s| s.id).collect();
    let plan = rename::build_plan(&lib, &ids);
    let conflicts: Vec<_> = plan.ops.iter().filter(|o| o.conflict.is_some()).collect();
    assert!(!conflicts.is_empty(), "expected conflicts");
    assert!(conflicts.iter().all(|o| !o.selected), "conflicting ops are deselected");
    assert!(conflicts.iter().any(|o| {
        let c = o.conflict.as_deref().unwrap();
        c.contains("already exists") || c.contains("same target")
    }));
    // Applying only the clean ops must never overwrite the existing file.
    let clean = plan.selected_ops();
    let before = fs::read(root.join("Other (2020)/Season 01/Other - S01E01.mkv")).unwrap();
    let _ = rename::apply_plan(&mut lib, &clean);
    let after = fs::read(root.join("Other (2020)/Season 01/Other - S01E01.mkv")).unwrap();
    assert_eq!(before, after);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn absolute_numbers_map_to_seasons_and_manual_renumber_works() {
    let base = tmp_dir("absolute");
    let root = base.join("library");
    touch(&root.join("Long Show/Long Show - 13.mkv"));
    touch(&root.join("Long Show/Long Show - 14.mkv"));

    let mut lib = Library::default();
    lib.roots.push(root.clone());
    lib.settings = test_settings();
    let shows = scan::scan_library(&[root.clone()], &lib.settings);
    scan::merge_scan(&mut lib, shows);
    let id = lib.shows[0].id;

    let mut episodes = Vec::new();
    for n in 1..=12u32 {
        episodes.push(MetaEpisode { season: 1, number: n, title: format!("S1 Episode {n}"), absolute: Some(n), airdate: None });
    }
    for n in 1..=4u32 {
        episodes.push(MetaEpisode { season: 2, number: n, title: format!("S2 Episode {n}"), absolute: Some(12 + n), airdate: None });
    }
    {
        let s = lib.show_mut(id).unwrap();
        s.matched = Some(MatchInfo {
            provider: Provider::AniList,
            remote_id: 7,
            name: "Long Show".into(),
            year: Some(2021),
            overview: String::new(),
            kind: MediaKind::Anime,
            episodes,
            total_episodes: Some(16),
            tvdb_id: None,
            tmdb_id: None,
            imdb_id: None,
            poster_url: None,
            rating: None,
            rating_source: None,
            rating_votes: None,
            genres: Vec::new(),
            studios: Vec::new(),
            status: None,
            runtime: None,
            season_label: None,
            source: None,
            mal_id: None,
            mal_url: None,
            anilist_id: None,
            page_url: None,
        });
        auto_map_absolute(s, false);
        assert_eq!(s.files[0].season, Some(2));
        assert_eq!(s.files[0].episode, Some(1));
        assert_eq!(s.files[1].season, Some(2));
        assert_eq!(s.files[1].episode, Some(2));

        // Manual renumber: season 2 from 1..n in current episode order.
        s.files[0].episode = Some(7);
        s.files[1].episode = Some(8);
        renumber_sequential(s);
        assert_eq!(s.files[0].episode, Some(1));
        assert_eq!(s.files[1].episode, Some(2));
        assert_eq!(s.files[0].season, Some(2));
        assert!(s.files[0].manual);
    }

    let plan = rename::build_plan(&lib, &[id]);
    assert!(plan
        .ops
        .iter()
        .any(|o| o.to == root.join("Long Show (2021)/Season 02/Long Show - S02E01 - S2 Episode 1.mkv")));
    assert!(plan
        .ops
        .iter()
        .any(|o| o.to == root.join("Long Show (2021)/Season 02/Long Show - S02E02 - S2 Episode 2.mkv")));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn unmatched_files_without_numbers_are_skipped_not_guessed() {
    let base = tmp_dir("skip");
    let root = base.join("library");
    touch(&root.join("Mystery Show/part one.mkv"));
    touch(&root.join("Mystery Show/part two.mkv"));
    let mut lib = Library::default();
    lib.roots.push(root.clone());
    lib.settings = test_settings();
    // The two files have different parsed titles -> split into two movie items; force one
    // TV item via a single folder with S/E-less files sharing a title is not possible, so
    // build the show item from a renamed pair.
    let shows = scan::scan_library(&[root.clone()], &lib.settings);
    scan::merge_scan(&mut lib, shows);
    for show in &mut lib.shows {
        show.container = false;
        show.dir = root.join("Mystery Show");
        show.kind = MediaKind::Tv;
    }
    // Both "movies" now describe the same dir; keep one show holding both files.
    let mut first = lib.shows.remove(0);
    let second = lib.shows.remove(0);
    first.files.extend(second.files);
    lib.shows.push(first);
    let id = lib.shows[0].id;

    let plan = rename::build_plan(&lib, &[id]);
    assert_eq!(plan.ops.len(), 0);
    assert_eq!(plan.skipped.len(), 2, "both files are skipped: {:?}", plan.skipped);
    assert!(plan.skipped[0].contains("no episode number"));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn disabled_files_are_not_renamed() {
    let base = tmp_dir("include");
    let root = base.join("library");
    touch(&root.join("Show/Show.S01E01.mkv"));
    touch(&root.join("Show/Show.S01E02.mkv"));
    let mut lib = Library::default();
    lib.roots.push(root.clone());
    lib.settings = test_settings();
    let shows = scan::scan_library(&[root.clone()], &lib.settings);
    scan::merge_scan(&mut lib, shows);
    lib.shows[0].files[1].include = false;
    let id = lib.shows[0].id;
    let plan = rename::build_plan(&lib, &[id]);
    assert_eq!(plan.ops.len(), 1);
    assert!(plan.ops[0].from.ends_with("Show.S01E01.mkv"));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn spaced_sxx_exx_and_prefixed_season_folders_group_into_one_show() {
    let base = tmp_dir("spaced");
    let root = base.join("library");
    let show = root.join("HIGHLANDER Cartoons (1994-2007) - Complete Animated TV Series and ANIME Movie - 1080p x264");
    touch(&show.join("1a. Season 1 (1994-95)/HIGHLANDER (T.A.S) - S01 E01 - The Last of the MacLeods (1080p - Web-DL).mp4"));
    touch(&show.join("1a. Season 1 (1994-95)/HIGHLANDER (T.A.S) - S01 E02 - A Taste of Betrayal (1080p - Web-DL).mp4"));
    touch(&show.join("1b. Season 2 (1995-96)/HIGHLANDER (T.A.S) - S02 E01 - The Sword of Evil (1080p - AMZN Web-DL).mp4"));
    touch(&show.join("1b. Season 2 (1995-96)/HIGHLANDER (T.A.S) - S02 E02 - The Eye of Heaven (1080p - AMZN Web-DL).mp4"));
    touch(&show.join("2. Flash Series (2001)/Highlander (The METHOS Chronicles) - Episode 01 (360p).mp4"));
    touch(&show.join("3. Anime Movie (2007)/Highlander - The Search for Vengeance (2007 - 1080p BluRay).mp4"));
    touch(&show.join("3. Anime Movie (2007)/Highlander - The Search for Vengeance (2007 - 1080p BluRay).srt"));

    let shows = scan::scan_library(&[root.clone()], &test_settings());
    assert_eq!(shows.len(), 2, "expected one show plus the standalone movie, got {:?}",
        shows.iter().map(|s| (&s.guess_title, s.files.len())).collect::<Vec<_>>());
    let tv = shows.iter().find(|s| s.dir == show).expect("TV show folder");
    assert!(!tv.container);
    assert_eq!(tv.kind, MediaKind::Tv);
    assert_eq!(tv.files.len(), 5);
    assert_eq!(tv.seasons(), vec![1, 2, 3]);
    assert_eq!(
        tv.files.iter().map(|f| (f.season, f.episode)).collect::<Vec<_>>(),
        vec![(Some(1), Some(1)), (Some(1), Some(2)), (Some(2), Some(1)), (Some(2), Some(2)), (Some(3), Some(1))]
    );
    assert!(tv.files.iter().any(|f| f.parsed.episode_title_hint.as_deref() == Some("The Last of the MacLeods")));
    assert_eq!(tv.files[4].companions.len(), 0);

    let movie = shows.iter().find(|s| s.dir == show.join("3. Anime Movie (2007)")).unwrap();
    assert_eq!(movie.kind, MediaKind::Movie);
    assert_eq!(movie.files.len(), 1);
    assert_eq!(movie.files[0].companions.len(), 1);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn cache_roundtrip_for_metadata() {
    // No network needed: exercises the on-disk cache helpers with an explicit config dir.
    let base = tmp_dir("cache");
    std::env::set_var("KURATOR_CONFIG_DIR", base.join("config"));
    let m = demo_match();
    crate::persist::store_cached_match(&m);
    let loaded = crate::persist::load_cached_match(m.provider, m.remote_id).expect("cached");
    assert_eq!(loaded.name, "Show Name");
    assert_eq!(loaded.episodes.len(), 3);
    std::env::remove_var("KURATOR_CONFIG_DIR");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn search_result_shape_is_stable() {
    // Guards the fields the UI relies on when building a request from an existing match.
    let m = demo_match();
    let r = SearchResult {
        provider: m.provider,
        remote_id: m.remote_id,
        name: m.name.clone(),
        year: m.year,
        kind: m.kind,
        overview: m.overview.clone(),
        extra: String::new(),
        tvdb_id: m.tvdb_id,
        tmdb_id: m.tmdb_id,
        poster_url: m.poster_url.clone(),
    };
    assert_eq!(r.provider, Provider::Tvmaze);
    assert_eq!(r.name, "Show Name");
}

#[test]
fn scan_groups_subfolders_as_seasons_of_one_show() {
    let base = tmp_dir("seasons");
    let root = base.join("library");
    // Standard season folders.
    touch(&root.join("Season Test Show/Season 1/Season.Test.Show.S01E01.mkv"));
    touch(&root.join("Season Test Show/Season 1/Season.Test.Show.S01E02.mkv"));
    touch(&root.join("Season Test Show/Season 2/Season.Test.Show.S02E01.mkv"));
    // Numbered and worded season folders with anime-style absolute numbering.
    touch(&root.join("Numbered Show/01/Numbered.Show - 01.mkv"));
    touch(&root.join("Numbered Show/02/Numbered.Show - 05.mkv"));
    touch(&root.join("Ordinal Show/Part One/Ordinal.Show - 01.mkv"));
    touch(&root.join("Ordinal Show/Part Two/Ordinal.Show - 06.mkv"));
    // Anime in a "Season 2" folder: the folder hint must win over synthetic season 1.
    touch(&root.join("Split Season/Season 2/Split.Season - 05.mkv"));
    // Arbitrary sub-folder names inside a show folder become seasons in natural order.
    touch(&root.join("Arc Show/Alpha Arc/Arc.Show - 01.mkv"));
    touch(&root.join("Arc Show/Beta Arc/Arc.Show - 04.mkv"));
    // Two real shows inside a category folder must stay separate.
    touch(&root.join("Category/Show A/Show A - 01.mkv"));
    touch(&root.join("Category/Show B/Show B - 01.mkv"));
    // Flat movie folder still splits per title.
    touch(&root.join("Movies/Spirited.Away.2001.1080p.mkv"));
    touch(&root.join("Movies/Your.Name.2016.1080p.mkv"));

    let shows = scan::scan_library(&[root.clone()], &test_settings());
    let names: Vec<_> = shows.iter().map(|s| s.guess_title.clone()).collect();
    assert_eq!(
        shows.len(),
        9,
        "expected 9 items (6 shows + 2 category shows + ...), got {:?}",
        names
    );

    let multi = shows.iter().find(|s| s.guess_title == "Season Test Show").unwrap();
    assert_eq!(multi.dir, root.join("Season Test Show"));
    assert_eq!(multi.seasons(), vec![1, 2]);
    assert_eq!(multi.files.iter().map(|f| (f.season, f.episode)).collect::<Vec<_>>(), vec![
        (Some(1), Some(1)),
        (Some(1), Some(2)),
        (Some(2), Some(1)),
    ]);

    let numbered = shows.iter().find(|s| s.guess_title == "Numbered Show").unwrap();
    assert_eq!(numbered.dir, root.join("Numbered Show"));
    assert_eq!(numbered.files[0].season, Some(1));
    assert_eq!(numbered.files[0].episode, Some(1));
    assert_eq!(numbered.files[1].season, Some(2));
    assert_eq!(numbered.files[1].episode, Some(5));

    let ordinal = shows.iter().find(|s| s.guess_title == "Ordinal Show").unwrap();
    assert_eq!(ordinal.seasons(), vec![1, 2]);
    assert_eq!(ordinal.files[1].episode, Some(6));

    let split = shows.iter().find(|s| s.guess_title == "Split Season").unwrap();
    assert_eq!(split.files.len(), 1);
    assert_eq!(split.files[0].season, Some(2), "folder hint wins over synthetic season 1");
    assert_eq!(split.files[0].episode, Some(5));
    assert_eq!(split.files[0].season_hint, Some(2));

    let arc = shows.iter().find(|s| s.guess_title == "Arc Show").unwrap();
    assert_eq!(arc.dir, root.join("Arc Show"));
    assert_eq!(arc.seasons(), vec![1, 2]);
    assert_eq!(arc.files[0].episode, Some(1));
    assert_eq!(arc.files[1].episode, Some(4));

    assert!(shows.iter().any(|s| s.guess_title == "Show A" && s.files.len() == 1));
    assert!(shows.iter().any(|s| s.guess_title == "Show B" && s.files.len() == 1));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn renumber_keeps_folder_season_and_reset_does_not_break_it() {
    let base = tmp_dir("reset");
    let root = base.join("library");
    touch(&root.join("Reset Show/Season 2/Reset.Show.S02E03.mkv"));
    touch(&root.join("Reset Show/Season 3/Reset.Show.S03E01.mkv"));
    let mut lib = Library::default();
    lib.roots.push(root.clone());
    lib.settings = test_settings();
    let shows = scan::scan_library(&[root.clone()], &lib.settings);
    scan::merge_scan(&mut lib, shows);
    let id = lib.shows[0].id;
    {
        let s = lib.show_mut(id).unwrap();
        s.matched = Some(demo_match());
        // Simulate a manual edit then reset.
        s.files[0].season = Some(9);
        s.files[0].episode = Some(9);
        s.files[0].manual = true;
    }
    crate::app::reset_numbering(lib.show_mut(id).unwrap());
    let s = lib.show(id).unwrap();
    assert_eq!(s.files[0].season, Some(2));
    assert_eq!(s.files[0].episode, Some(3));
    assert_eq!(s.files[1].season, Some(3));
    assert_eq!(s.files[1].episode, Some(1));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn absolute_numbering_inside_season_folder_maps_with_hint() {
    let base = tmp_dir("abs_season");
    let root = base.join("library");
    touch(&root.join("Long Show/Season 2/Long.Show - 14.mkv"));
    let mut lib = Library::default();
    lib.roots.push(root.clone());
    lib.settings = test_settings();
    let shows = scan::scan_library(&[root.clone()], &lib.settings);
    scan::merge_scan(&mut lib, shows);
    let id = lib.shows[0].id;
    let mut episodes = vec![];
    for n in 1..=12 {
        episodes.push(MetaEpisode { season: 1, number: n, title: format!("S1 Episode {n}"), absolute: Some(n), airdate: None });
    }
    for n in 1..=12 {
        episodes.push(MetaEpisode { season: 2, number: n, title: format!("S2 Episode {n}"), absolute: Some(12 + n), airdate: None });
    }
    {
        let s = lib.show_mut(id).unwrap();
        s.matched = Some(MatchInfo {
            provider: Provider::AniList,
            remote_id: 9,
            name: "Long Show".into(),
            year: None,
            overview: String::new(),
            kind: MediaKind::Anime,
            episodes,
            total_episodes: Some(24),
            tvdb_id: None,
            tmdb_id: None,
            imdb_id: None,
            poster_url: None,
            rating: None,
            rating_source: None,
            rating_votes: None,
            genres: Vec::new(),
            studios: Vec::new(),
            status: None,
            runtime: None,
            season_label: None,
            source: None,
            mal_id: None,
            mal_url: None,
            anilist_id: None,
            page_url: None,
        });
    }
    let s = lib.show(id).unwrap();
    assert_eq!(s.files[0].season, Some(2), "season folder hint applies to absolute numbering");
    assert_eq!(s.files[0].episode, Some(14));
    // And reset keeps the folder season (S02E02 for absolute 14).
    crate::app::reset_numbering(lib.show_mut(id).unwrap());
    let s = lib.show(id).unwrap();
    assert_eq!(s.files[0].season, Some(2));
    assert_eq!(s.files[0].episode, Some(14));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn per_show_cleanup_detection_scopes_rename() {
    let base = tmp_dir("scope");
    let root = base.join("library");
    touch(&root.join("Dirty Show/Dirty.Show.S01E01.mkv"));
    touch(&root.join("Clean Show (2010)/Season 01/Clean Show - S01E01 - Pilot.mkv"));
    let mut lib = Library::default();
    lib.roots.push(root.clone());
    lib.settings = test_settings();
    let shows = scan::scan_library(&[root.clone()], &lib.settings);
    scan::merge_scan(&mut lib, shows);
    let dirty = lib.shows.iter().find(|s| s.guess_title == "Dirty Show").unwrap().id;
    let clean = lib.shows.iter().find(|s| s.guess_title == "Clean Show").unwrap().id;
    {
        let dm = demo_match();
        lib.show_mut(dirty).unwrap().matched = Some(dm);
        let mut cm = demo_match();
        cm.name = "Clean Show".into();
        lib.show_mut(clean).unwrap().matched = Some(cm);
    }
    let dirty_plan = rename::build_plan(&lib, &[dirty]);
    assert!(!dirty_plan.ops.is_empty());
    assert!(dirty_plan.ops.iter().all(|o| o.show_id == dirty), "single-show plan only touches that show");
    assert!(rename::show_needs_cleanup(&lib, dirty));
    assert!(!rename::show_needs_cleanup(&lib, clean), "already-renamed show needs no cleanup");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn x_files_season_packs_group_into_one_show() {
    let base = tmp_dir("xfiles");
    let root = base.join("library");
    touch(&root.join(
        "The.X-Files.S01-S011/The.X-Files.S02.1080p.Bluray.x265-HiQVE/The.X-Files.S02E01.1080p.Bluray.x265-HiQVE.mkv",
    ));
    touch(&root.join(
        "The.X-Files.S01-S011/The.X-Files.S02.1080p.Bluray.x265-HiQVE/The.X-Files.S02E02.1080p.Bluray.x265-HiQVE.mkv",
    ));
    touch(&root.join(
        "The.X-Files.S01-S011/The.X-Files.S03.1080p.Bluray.x265-HiQVE/The.X-Files.S03E01.1080p.Bluray.x265-HiQVE.mkv",
    ));
    touch(&root.join(
        "The.X-Files.S01-S011/The.X-Files.S04.1080p.Bluray.x265-HiQVE/The.X-Files.S04E01.1080p.Bluray.x265-HiQVE.mkv",
    ));

    assert_eq!(
        crate::parse::parse_folder_name("The.X-Files.S01-S011").0,
        "The X-Files"
    );

    let shows = scan::scan_library(&[root.clone()], &test_settings());
    assert_eq!(
        shows.len(),
        1,
        "shows: {:?}",
        shows
            .iter()
            .map(|s| (&s.guess_title, &s.dir, s.files.len()))
            .collect::<Vec<_>>()
    );
    let x = &shows[0];
    assert_eq!(x.guess_title, "The X-Files");
    assert_eq!(x.folder_name, "The.X-Files.S01-S011");
    assert_eq!(x.dir, root.join("The.X-Files.S01-S011"));
    assert_eq!(x.kind, MediaKind::Tv);
    assert_eq!(x.seasons(), vec![2, 3, 4]);
    assert_eq!(x.files.len(), 4);
    assert!(x.files.iter().all(|f| f.episode == Some(1) || f.episode == Some(2)));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn root_default_kind_and_show_override_survive_rescan() {
    let base = tmp_dir("root_kinds");
    let anime_root = base.join("Anime");
    let movie_root = base.join("Movies");
    touch(&anime_root.join("Some Show/Some.Show.S01E01.mkv"));
    touch(&movie_root.join("Other/Other.S01E01.mkv"));

    let mut lib = Library::default();
    lib.add_root(anime_root.clone());
    lib.add_root(movie_root.clone());
    lib.settings = test_settings();
    lib.set_root_kind(&anime_root, MediaKind::Anime);
    lib.set_root_kind(&movie_root, MediaKind::Movie);
    let roots = vec![anime_root.clone(), movie_root.clone()];
    let shows = scan::scan_library_with_kinds(&roots, &lib.root_kinds, &lib.settings);
    scan::merge_scan(&mut lib, shows);

    let anime_id = lib.shows.iter().find(|s| s.root == anime_root).unwrap().id;
    let movie_id = lib.shows.iter().find(|s| s.root == movie_root).unwrap().id;
    assert_eq!(lib.show(anime_id).unwrap().kind, MediaKind::Anime);
    assert_eq!(lib.show(movie_id).unwrap().kind, MediaKind::Movie);
    assert_eq!(lib.show(anime_id).unwrap().kind_override, None);

    // Per-entity override beats the folder default.
    {
        let s = lib.show_mut(anime_id).unwrap();
        s.kind_override = Some(MediaKind::Tv);
        s.kind = MediaKind::Tv;
    }

    // Changing the folder default and rescanning updates normal shows but keeps overrides.
    lib.set_root_kind(&anime_root, MediaKind::Movie);
    let shows = scan::scan_library_with_kinds(&roots, &lib.root_kinds, &lib.settings);
    scan::merge_scan(&mut lib, shows);
    assert_eq!(lib.show(anime_id).unwrap().kind, MediaKind::Tv, "manual override survives rescan");
    assert_eq!(lib.show(anime_id).unwrap().kind_override, Some(MediaKind::Tv));
    assert_eq!(lib.show(movie_id).unwrap().kind, MediaKind::Movie);
    assert_eq!(lib.show(movie_id).unwrap().kind_override, None);

    // Clear the mapping -> root kind returns to auto-detect.
    lib.set_root_kind(&movie_root, MediaKind::Unknown);
    assert_eq!(lib.root_kind(&movie_root), MediaKind::Unknown);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn sidebar_episode_progress_counts_owned_out_of_metadata() {
    let base = tmp_dir("progress");
    let root = build_demo_tree(&base);
    let shows = scan::scan_library(&[root.clone()], &test_settings());

    let mut sn = shows.iter().find(|s| s.guess_title == "Show Name").unwrap().clone();
    assert_eq!(sn.episode_progress(), None, "unmatched shows have no progress");
    sn.matched = Some(demo_match()); // 3 metadata episodes
    assert_eq!(sn.episode_progress(), Some((2, 3)), "2 of 3 files match S01E01/E02");

    // A metadata episode with no file, plus a file that is not in metadata.
    sn.files[0].episode = Some(2); // duplicate episode: counts once
    assert_eq!(sn.episode_progress(), Some((1, 3)));
    sn.files[0].episode = Some(99); // not in metadata
    sn.files[1].episode = Some(99);
    assert_eq!(sn.episode_progress(), Some((0, 3)));

    // Movies do not show an episode fraction.
    let mut movie = shows.iter().find(|s| s.guess_title == "Spirited Away").unwrap().clone();
    movie.kind = MediaKind::Movie;
    movie.matched = Some(demo_match());
    assert_eq!(movie.episode_progress(), None);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn offline_root_keeps_matches_until_show_deleted_or_drive_returns() {
    let base = tmp_dir("offline");
    let root = base.join("library");
    touch(&root.join("Show A/Show.A.S01E01.mkv"));
    touch(&root.join("Show B/Show.B.S01E01.mkv"));

    let mut lib = Library::default();
    lib.roots.push(root.clone());
    lib.settings = test_settings();
    let shows = scan::scan_library(&[root.clone()], &lib.settings);
    scan::merge_scan(&mut lib, shows);
    let a_id = lib.shows.iter().find(|s| s.guess_title == "Show A").unwrap().id;
    let b_id = lib.shows.iter().find(|s| s.guess_title == "Show B").unwrap().id;
    {
        let s = lib.show_mut(a_id).unwrap();
        s.matched = Some(demo_match());
        s.files[0].title_override = Some("Custom title".into());
    }
    {
        let s = lib.show_mut(b_id).unwrap();
        s.matched = Some(demo_match());
    }

    // Simulate an unplugged drive: the whole root is unavailable during a scan.
    let moved_root = base.join("library_unplugged");
    fs::rename(&root, &moved_root).unwrap();
    let unplugged = scan::scan_library(&[root.clone()], &lib.settings);
    assert!(unplugged.is_empty());
    let stats = scan::merge_scan(&mut lib, unplugged);
    assert_eq!(stats.missing, 2);
    assert_eq!(lib.shows.len(), 2, "offline shows are kept in the library");
    let a = lib.show(a_id).unwrap();
    assert!(a.missing);
    assert_eq!(a.matched.as_ref().unwrap().remote_id, 42);
    assert_eq!(a.files[0].title_override.as_deref(), Some("Custom title"));
    assert!(a.files[0].path.starts_with(&root));
    assert!(!rename::show_needs_cleanup(&lib, a_id));
    let plan = rename::build_plan(&lib, &[a_id, b_id]);
    assert!(plan.ops.is_empty(), "offline shows are skipped by rename plans");

    // JSON round-trip keeps the offline show and its match.
    let json = serde_json::to_string(&lib).unwrap();
    let restored: Library = serde_json::from_str(&json).unwrap();
    let ra = restored.show(a_id).unwrap();
    assert!(ra.missing);
    assert_eq!(ra.matched.as_ref().unwrap().remote_id, 42);

    // Drive comes back with one show folder removed: that show stays offline, the other
    // is online again with the same id, match and edits.
    fs::rename(&moved_root, &root).unwrap();
    fs::remove_dir_all(root.join("Show B")).unwrap();
    let reconnected = scan::scan_library(&[root.clone()], &lib.settings);
    let stats = scan::merge_scan(&mut lib, reconnected);
    assert_eq!(stats.missing, 1);
    let a = lib.show(a_id).unwrap();
    assert!(!a.missing);
    assert_eq!(a.matched.as_ref().unwrap().remote_id, 42);
    assert_eq!(a.files[0].title_override.as_deref(), Some("Custom title"));
    assert!(lib.show(b_id).unwrap().missing);
    assert_eq!(lib.show(b_id).unwrap().matched.as_ref().unwrap().remote_id, 42);

    // Explicit deletion removes the offline show from the library.
    lib.shows.retain(|s| s.id != b_id);
    assert_eq!(lib.shows.len(), 1);
    assert!(lib.show(b_id).is_none());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn audio_cleanup_plan_ignores_single_track_and_cleans_dual_audio_video() {
    if crate::audio::check_tools().is_err() {
        return;
    }
    let base = tmp_dir("audio_plan");
    let root = base.join("library");
    let season = root.join("Show").join("Season 01");
    fs::create_dir_all(&season).unwrap();
    let dual = season.join("Show - S01E01.mkv");
    let single = season.join("Show - S01E02.mkv");
    let make = |out: &Path, with_second: bool| {
        let mut cmd = std::process::Command::new("ffmpeg");
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=32x24:r=10:d=0.3",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=0.3",
        ]);
        if with_second {
            cmd.args(["-f", "lavfi", "-i", "sine=f=660:d=0.3"]);
        }
        cmd.args(["-map", "0:v", "-map", "1:a"]);
        if with_second {
            cmd.args(["-map", "2:a"]);
        }
        cmd.args([
            "-c:v",
            "mpeg4",
            "-c:a",
            "aac",
            "-metadata:s:a:0",
            "language=eng",
        ]);
        if with_second {
            cmd.args(["-metadata:s:a:1", "language=jpn"]);
        }
        cmd.arg(out);
        assert!(cmd.status().expect("run ffmpeg").success());
    };
    make(&dual, true);
    make(&single, false);

    let mut lib = Library::default();
    lib.roots.push(root.clone());
    lib.settings = test_settings();
    lib.settings.audio_keep_languages = "eng".into();
    let shows = scan::scan_library(&[root.clone()], &lib.settings);
    scan::merge_scan(&mut lib, shows);
    let id = lib.shows[0].id;

    // Names are already clean, so the rename plan is empty while the Cleanup plan
    // contains the dual-audio file; the single-track file is ignored.
    let rename_plan = rename::build_plan(&lib, &[id]);
    assert!(rename_plan.ops.is_empty(), "unexpected renames: {:?}", rename_plan.ops);
    assert!(!rename::show_needs_cleanup(&lib, id));

    let cleanup = crate::audio::build_cleanup_plan(&lib, &[id]);
    assert_eq!(cleanup.ops.len(), 1);
    assert_eq!(cleanup.ops[0].path, dual);
    assert_eq!(cleanup.ops[0].track_labels, vec!["eng", "jpn"]);
    assert_eq!(cleanup.ops[0].keep_labels, vec!["eng"]);
    assert_eq!(cleanup.ops[0].keep_languages, vec!["eng"]);
    assert!(cleanup.ops[0].keep_unknown);
    assert_eq!(cleanup.ignored.len(), 1, "{:?}", cleanup.ignored);
    assert!(cleanup.ignored[0].contains("only one audio track"));

    // An empty keep list produces a warning and no ops.
    lib.settings.audio_keep_languages = "  ".into();
    let empty = crate::audio::build_cleanup_plan(&lib, &[id]);
    assert!(empty.ops.is_empty());
    assert!(!empty.warnings.is_empty());
    lib.settings.audio_keep_languages = "eng".into();

    // Clean the planned file; afterwards the show is clean.
    let outcome = crate::audio::clean_file(
        &cleanup.ops[0].path,
        &cleanup.ops[0].keep_languages,
        cleanup.ops[0].keep_unknown,
    )
    .unwrap();
    match outcome {
        crate::audio::CleanOutcome::Cleaned { removed, kept } => {
            assert_eq!(removed, vec!["jpn"]);
            assert_eq!(kept, vec!["eng"]);
        }
        other => panic!("expected Cleaned, got {other:?}"),
    }
    let probed = crate::audio::probe(&dual).unwrap();
    assert_eq!(probed.audio.len(), 1);
    assert_eq!(probed.audio[0].language.as_deref(), Some("eng"));
    let after = crate::audio::build_cleanup_plan(&lib, &[id]);
    assert!(after.ops.is_empty());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn media_info_reports_video_codec_and_audio_languages() {
    assert_eq!(crate::audio::video_codec_label("h264"), "H.264");
    assert_eq!(crate::audio::video_codec_label("hevc"), "HEVC");
    assert_eq!(crate::audio::video_codec_label("av1"), "AV1");
    assert_eq!(crate::audio::video_codec_label("vp9"), "VP9");
    assert_eq!(crate::audio::video_codec_label("mpeg4"), "MPEG-4");
    assert_eq!(crate::audio::video_codec_label(""), "Unknown");

    if crate::audio::check_tools().is_err() {
        return;
    }
    let base = tmp_dir("media_info");
    let file = base.join("Show - S01E01.mkv");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=32x24:r=10:d=0.3",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=0.3",
            "-f",
            "lavfi",
            "-i",
            "sine=f=660:d=0.3",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:a",
            "-c:v",
            "hevc",
            "-c:a",
            "aac",
            "-metadata:s:a:0",
            "language=eng",
            "-metadata:s:a:1",
            "language=jpn",
        ])
        .arg(&file)
        .status()
        .expect("run ffmpeg");
    assert!(status.success());

    let info = crate::audio::probe(&file).unwrap();
    assert_eq!(info.video_codec.as_deref(), Some("HEVC"));
    assert_eq!(info.audio_languages, vec!["eng", "jpn"]);

    // Cached info is fresh for the unchanged file and goes stale when replaced.
    let (size, mtime) = file_stamp(&file).unwrap();
    let cached = CachedMediaInfo {
        size,
        mtime,
        video_codec: info.video_codec.clone(),
        audio_languages: info.audio_languages.clone(),
    };
    assert!(cached.is_fresh(&file));
    fs::write(&file, b"replaced").unwrap();
    assert!(!cached.is_fresh(&file));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn merge_scan_preserves_cached_media_info_and_disk_size() {
    let base = tmp_dir("cached_media");
    let root = base.join("library");
    let show_dir = root.join("Show");
    fs::create_dir_all(&show_dir).unwrap();
    let video = show_dir.join("Show - S01E01.mkv");
    fs::write(&video, b"video").unwrap();
    let (size, mtime) = file_stamp(&video).unwrap();
    let cached = CachedMediaInfo {
        size,
        mtime,
        video_codec: Some("H.264".into()),
        audio_languages: vec!["eng".into(), "jpn".into()],
    };
    let disk = CachedDiskSize {
        dir: show_dir.clone(),
        files: 1,
        video_bytes: size,
        bytes: size + 100,
    };

    let mut lib = Library::default();
    lib.settings = test_settings();
    let mut shows = scan::scan_library(&[root.clone()], &lib.settings);
    shows[0].disk_size = Some(disk.clone());
    shows[0].files[0].media_info = Some(cached.clone());
    scan::merge_scan(&mut lib, shows);

    let rescanned = scan::scan_library(&[root.clone()], &lib.settings);
    scan::merge_scan(&mut lib, rescanned);
    assert_eq!(lib.shows[0].disk_size, Some(disk));
    assert_eq!(lib.shows[0].files[0].media_info, Some(cached));
    assert!(lib.shows[0].files[0].media_info.as_ref().unwrap().is_fresh(&video));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn directory_size_includes_companion_files() {
    let base = tmp_dir("disk_size");
    let show = base.join("Show");
    touch(&show.join("Show - S01E01.mkv"));
    fs::write(show.join("Show - S01E01.mkv"), vec![b'v'; 2048]).unwrap();
    fs::write(show.join("Show - S01E01.en.srt"), vec![b's'; 512]).unwrap();
    fs::create_dir_all(show.join("Season 2")).unwrap();
    fs::write(show.join("Season 2/Show - S02E01.mkv"), vec![b'v'; 1024]).unwrap();
    assert_eq!(directory_size(&show), 2048 + 512 + 1024);
    assert_eq!(directory_size(&show.join("missing")), 0);

    let _ = fs::remove_dir_all(&base);
}
