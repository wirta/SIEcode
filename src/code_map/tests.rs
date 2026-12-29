// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use super::find::name_words;
use super::*;

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    root
}

fn ask(root: &tempfile::TempDir, question: &str) -> String {
    command(root.path(), question).unwrap()
}

#[test]
fn a_searched_name_lists_users_the_text_does_not_show() {
    let root = project(&[
        (
            "src/main.rs",
            "mod store;\nmod app;\nfn main() { app::run(); }\n",
        ),
        (
            "src/store.rs",
            "pub fn open_db() {}\n#[test]\nfn opens() { open_db(); }\n",
        ),
        (
            "src/app.rs",
            "use crate::store::open_db;\npub fn run() { open_db(); }\npub fn load() { crate::store::open_db(); }\n",
        ),
    ]);
    let cancel = AtomicBool::new(false);
    let users = direct_users(root.path(), "store::open_db", &cancel).unwrap();
    assert_eq!(
        users["used_directly_by"],
        json!(["app::load  src/app.rs:3", "app::run  src/app.rs:2"])
    );
    assert_eq!(users["tests"], 1);
    // Words and unknown names are left to the text search.
    assert!(direct_users(root.path(), "open the db", &cancel).is_none());
    assert!(direct_users(root.path(), "store::missing", &cancel).is_none());
}

#[test]
fn rust_connections_cross_files_and_follow_edits() {
    let root = project(&[
        (
            "src/main.rs",
            "mod store;\nmod view;\npub use store::Store as Saved;\nfn main() { view::show(&Saved::open()); }\n",
        ),
        (
            "src/store.rs",
            "//! Keeps things.\npub struct Store { log: Log }\nimpl Store {\n    pub fn open() -> Self { todo!() }\n    pub fn save(&self) { self.log.write(); }\n}\nstruct Log;\nimpl Log { fn write(&self) {} }\n",
        ),
        (
            "src/view.rs",
            "use crate::Saved;\npub fn show(store: &Saved) { store.save(); }\n#[test]\nfn shows() { show(&Saved::open()); }\n#[cfg(test)]\nmod tests {\n    fn helper() { super::show(&crate::Saved::open()); }\n    #[test]\n    fn through_helper() { helper(); }\n}\n",
        ),
    ]);
    let answer = ask(&root, "explain Store::save");
    assert!(
        answer.contains("store::Log::write  src/store.rs:8"),
        "{answer}"
    );
    assert!(
        answer.contains("Used by (1):\n  view::show  src/view.rs:2"),
        "{answer}"
    );
    let answer = ask(&root, "explain Store");
    assert!(answer.contains("main  src/main.rs:4"), "{answer}");
    let answer = ask(&root, "explain method store::Store::save");
    assert!(answer.starts_with("method store::Store::save"), "{answer}");
    let answer = ask(&root, "find keeps");
    assert!(
        answer.contains("src/store.rs:1  //! Keeps things."),
        "{answer}"
    );
    let answer = ask(&root, "find write");
    assert!(
        answer.contains("method store::Log::write  src/store.rs:8"),
        "{answer}"
    );
    assert!(answer.contains("in store::Store::save:"), "{answer}");
    let answer = ask(&root, "path main Log::write");
    assert!(answer.contains("→ store::Log::write"), "{answer}");
    assert!(!answer.contains("possibly"), "{answer}");
    let answer = ask(&root, "impact Log::write");
    assert!(answer.contains("main  src/main.rs:4"), "{answer}");
    assert!(answer.contains("view::shows  src/view.rs:4"), "{answer}");
    assert!(answer.contains("view::tests::through_helper"), "{answer}");
    assert!(!answer.contains("view::tests::helper"), "{answer}");
    assert!(ask(&root, "overview").contains("src/store.rs (8) Keeps things."));
    // An edit by any program is in the next answer.
    std::fs::write(root.path().join("src/view.rs"), "pub fn show() {}\n").unwrap();
    let answer = ask(&root, "explain Store::save");
    assert!(answer.contains("No users found"), "{answer}");
    assert!(answer.contains("1 read again"), "{answer}");
}

#[test]
fn find_keeps_strong_locations_despite_noise_and_allows_expansion() {
    let root = project(&[
        (
            "src/pay.py",
            "def schedule_overdue_payment(invoice):\n    return invoice.date\n",
        ),
        ("src/other.py", "def schedule_overdue_payment(): pass\n"),
        ("guide.md", "# Chargeback dispute window\n"),
    ]);
    let noise = (0..60)
        .map(|i| format!("def invoice_{i}(): pass\n"))
        .collect::<String>();
    std::fs::write(root.path().join("noise.py"), noise).unwrap();
    for i in 0..8 {
        ask(
            &root,
            &format!("learn Invoice colors {i} | Color example noise.py:1"),
        );
    }
    ask(
        &root,
        "learn overdue payment | Tested: schedule runs on the due date src/pay.py:2",
    );
    ask(&root, "overview");
    let short = ask(&root, "find invoice invoice overdue payment schedule");
    assert!(
        short
            .lines()
            .nth(1)
            .unwrap()
            .contains("schedule_overdue_payment"),
        "{short}"
    );
    assert!(
        short.contains("due date") && !short.contains("Color example"),
        "{short}"
    );
    assert_eq!(short, ask(&root, "find invoice overdue payment schedule"));
    let long = ask(&root, "find --more invoice overdue payment schedule");
    assert!(
        long.len() > short.len() && long.contains("Color example"),
        "{long}"
    );
    let exact = ask(&root, "find schedule_overdue_payment");
    assert!(
        exact.contains("src/other.py:1") && exact.contains("src/pay.py:1"),
        "{exact}"
    );
    assert!(ask(&root, "find chargeback dispute").contains("guide.md:1"));
    std::fs::write(
        root.path().join("src/pay.py"),
        "def schedule_overdue_payment(): pass",
    )
    .unwrap();
    assert!(ask(&root, "find overdue payment").contains("CHECK: src/pay.py:2"));
}

#[test]
fn find_looks_past_common_words_and_endings_and_at_the_files_name() {
    let noise = (0..40)
        .map(|i| format!("def with_the_main_{i}(): pass\n"))
        .collect::<String>();
    let root = project(&[
        ("noise.py", &noise),
        (
            "window.py",
            "def paint():\n    pass\n\ndef restore():\n    paint()\n",
        ),
        ("other.py", "def restore():\n    pass\n"),
    ]);
    let answer = ask(&root, "find restoring the windows with a frame");
    let best = answer.lines().nth(1).unwrap_or_default();
    assert!(best.contains("window::restore  window.py:4"), "{answer}");
    assert!(!answer.contains("noise.py"), "{answer}");
    // A name that is itself a common word is still found.
    std::fs::write(root.path().join("from.py"), "def into(): pass\n").unwrap();
    assert!(ask(&root, "find into").contains("from::into  from.py:1"));
}

#[test]
fn find_names_the_function_whose_code_uses_the_words_not_a_quote_or_comment() {
    let root = project(&[
        (
            "stock.py",
            "def allocate(warehouse, shipping):\n    stock = warehouse.available\n    return shipping.reserve(stock)\n\ndef describe():\n    # warehouse shipping notes\n    return \"warehouse shipping\"\n",
        ),
        ("labels.json", "[\"warehouse shipping\"]"),
    ]);
    let answer = ask(&root, "find warehouse stock shipping");
    let best = answer.lines().nth(1).unwrap_or_default();
    assert!(best.contains("::allocate  stock.py:1"), "{answer}");
    assert!(!answer.contains("fn stock::describe"), "{answer}");
}

#[test]
fn batch_impact_keeps_targets_evidence_and_unresolved_names_separate() {
    let root = project(&[(
        "lib.rs",
        "fn one() {}\nfn two() {}\nfn both() { one(); two(); }\nfn just_one() { one(); }\n#[test] fn check() { both(); }\n",
    )]);
    ask(&root, "learn shared | Tested: one finding lib.rs:1-2");
    let answer = ask(&root, "impact [one, two, one, missing]");
    for row in [
        "[1, 2] lib::both  lib.rs:3",
        "[1] lib::just_one  lib.rs:4",
        "[1, 2] lib::check  lib.rs:5",
        "[3] missing",
        "#1 applies to [1, 2]",
    ] {
        assert!(answer.contains(row), "{answer}");
    }
    for item in ["one finding", "both  lib.rs:3", "check  lib.rs:5"] {
        assert_eq!(answer.matches(item).count(), 1, "{answer}");
    }
    assert_eq!(ask(&root, "impact one"), ask(&root, "impact [one, one]"));
    for invalid in ["[]", "[one,]", "[a,b,c,d,e,f,g,h,i]"] {
        assert!(command(root.path(), &format!("impact {invalid}")).is_err());
    }
    std::fs::write(
        root.path().join("lib.rs"),
        "fn one() {}\nfn two() { one(); }\nfn both() { two(); }\n",
    )
    .unwrap();
    let changed = ask(&root, "impact [one, two]");
    assert!(changed.contains("CHECK: lib.rs:1-2"), "{changed}");
    assert!(changed.contains("[2] lib::both  lib.rs:3"), "{changed}");
    assert!(
        changed.contains("Through those, 2 steps away (1):\n  [1] lib::both  lib.rs:3"),
        "{changed}"
    );
}

#[test]
fn explain_takes_a_batch_and_other_operations_say_they_take_one_target() {
    let root = project(&[("lib.rs", "fn one() {}\nfn two() { one(); }\n")]);
    ask(&root, "learn shared | Tested: one finding lib.rs:1-2");
    let answer = ask(&root, "explain [one, two, one, missing]");
    // Each target once and in order, and a note about several of them once.
    let first = answer.find("[1] one\n").expect(&answer);
    let second = answer.find("[2] two\n").expect(&answer);
    let third = answer.find("[3] missing\n").expect(&answer);
    assert!(first < second && second < third, "{answer}");
    assert!(!answer.contains("[4]"), "{answer}");
    assert_eq!(answer.matches("one finding").count(), 1, "{answer}");
    assert_eq!(ask(&root, "explain one"), ask(&root, "explain [one]"));
    for invalid in ["[]", "[one,]", "[a,b,c,d,e,f,g,h,i]"] {
        assert!(command(root.path(), &format!("explain {invalid}")).is_err());
    }
    let cancel = AtomicBool::new(false);
    for operation in ["path", "overview", "duplicates"] {
        let error = query(root.path(), operation, "[one, two]", "", "test", &cancel).unwrap_err();
        assert_eq!(
            error,
            format!("{operation} takes one target; explain and impact take [A, B].")
        );
    }
}

#[test]
fn production_checks_are_not_tests_and_reflection_remains_visible() {
    let root = project(&[
        ("Orders.cs", "class Orders { public void Submit() {} }"),
        (
            "HealthChecks/AvailabilityChecks.cs",
            "class AvailabilityChecks { public void Probe(Orders o) { o.Submit(); } }",
        ),
        (
            "ValidationChecks/Schema.cs",
            "class Schema { public void Match() { typeof(Orders).GetMethod(\"Submit\"); } }",
        ),
    ]);
    let answer = ask(&root, "impact Orders.Submit");
    assert!(
        answer.contains("Directly affected (1):\n  AvailabilityChecks::Probe"),
        "{answer}"
    );
    assert!(
        answer.contains("No tests found") && answer.contains("ValidationChecks/Schema.cs:1"),
        "{answer}"
    );
    assert!(
        answer.contains("Verify whether these are tests") && !answer.contains("test files: 0"),
        "{answer}"
    );
}

#[test]
fn a_key_repeated_through_a_data_file_leaves_room_for_other_files() {
    let cards: String = (0..5).map(|_| "  {\"CardPicture\": \"\"},\n").collect();
    let root = project(&[
        (
            "World/Store.cs",
            "class Store\n{\n    public string CardPicture { get; set; }\n}\n",
        ),
        ("Data/Cards.json", &format!("[\n{cards}]\n")),
        ("docs/cards.md", "`CardPicture` names the picture.\n"),
    ]);
    let answer = ask(&root, "explain Store.CardPicture");
    assert!(
        answer.contains("Named where no compiler checks (6):"),
        "{answer}"
    );
    assert_eq!(answer.matches("Data/Cards.json:").count(), 3, "{answer}");
    assert!(
        answer.contains("docs/cards.md:1 in documentation:")
            && answer.contains("  … and 2 more, in 1 file"),
        "{answer}"
    );
    let answer = ask(&root, "impact Store.CardPicture");
    assert!(
        answer.contains("Named where no compiler checks: 2 more, in 1 file"),
        "{answer}"
    );
}

#[test]
fn explain_leaves_out_what_cannot_call_a_rust_function() {
    let root = project(&[
        ("src/search.rs", "pub fn walk() {}\n"),
        (
            "src/main.rs",
            "mod search;\nfn main() { search::walk(); }\n",
        ),
        (
            "src/tools.rs",
            "pub fn run(name: &str) { match name { \"walk\" => {} _ => {} } }\n",
        ),
        (
            "tests/bench.py",
            "for root, dirs, files in os.walk(path):\n    pass\n",
        ),
        ("ui/app.js", "invoke(\"walk\");\n"),
    ]);
    let answer = ask(&root, "explain search::walk");
    assert!(
        answer.contains("Named where no compiler checks (1):\n  ui/app.js:1 in a string:"),
        "{answer}"
    );
}

#[test]
fn explain_and_impact_show_what_names_a_definition_where_no_compiler_checks() {
    let root = project(&[
        (
            "Game/Renderer.cs",
            "class Renderer\n{\n    private int _rippleVertices;\n    public Renderer(int segments) { _rippleVertices = segments * 2; }\n}\n",
        ),
        (
            "Game/Settings.cs",
            "class Settings\n{\n    public float RainDensity { get; set; }\n}\n",
        ),
        (
            "Game/Scene.cs",
            "class Scene\n{\n    float Density(Settings settings) => settings.RainDensity;\n}\n",
        ),
        (
            "Tools/Checks/Program.cs",
            "class Program\n{\n    static void Main() { var count = Reflect.Field<int>(new Renderer(4), \"_rippleVertices\"); }\n}\n",
        ),
        ("settings.json", "{\"RainDensity\": 0.6}\n"),
        (
            "docs/ARCHITECTURE.md",
            "`_rippleVertices` holds two vertices per segment.\n| RainDensity | streaks per pixel |\n",
        ),
        (
            "docs/archive/2025/ARCHITECTURE.md",
            "`_rippleVertices` held one vertex per segment.\n",
        ),
        ("scripts/plot.py", "print(settings.RainDensity)\n"),
        (
            "Game/OrderStore.cs",
            "partial class OrderStore { void Save() {} }\n",
        ),
        (
            "Game/OrderStore.Query.cs",
            "partial class OrderStore { void Find() {} }\n",
        ),
        ("docs/stores.md", "OrderStore keeps orders.\n"),
        (
            "Game/Level.cs",
            "class Level { public void LoadLevel() {} }\n",
        ),
        (
            "Tools/Editor.cs",
            "class Editor { public void LoadLevel() {} }\n",
        ),
        (
            "Game/Console.cs",
            "class Console { void Run(Level level) { Invoke(level, \"LoadLevel\"); } }\n",
        ),
        (
            "Game/Menu.cs",
            "class Menu { void Open(object screen) { Invoke(screen, \"LoadLevel\"); } }\n",
        ),
        (
            "docs/levels.md",
            "Call LoadLevel first.\n`Level.LoadLevel` reads the file.\n`Editor.LoadLevel` opens it.\n",
        ),
    ]);
    // A field that a check reads by reflection, and that a document describes. An archive
    // is history.
    let answer = ask(&root, "explain _rippleVertices");
    assert!(
        answer.contains("Named where no compiler checks (2):") && !answer.contains("archive"),
        "{answer}"
    );
    let string = answer
        .find("Tools/Checks/Program.cs:3 in a string:")
        .expect(&answer);
    let document = answer
        .find("docs/ARCHITECTURE.md:1 in documentation:")
        .expect(&answer);
    assert!(string < document, "{answer}");
    // Impact shows the string once, not again as a use by name, and still says that the
    // file may be a test.
    let answer = ask(&root, "impact _rippleVertices");
    assert!(
        answer.contains("Tools/Checks/Program.cs:3 in a string:")
            && !answer.contains("Possible uses by name"),
        "{answer}"
    );
    assert!(answer.contains("Name matches in 1 file(s)"), "{answer}");
    // A setting that data holds, a script in another language reads and a table names.
    let answer = ask(&root, "impact RainDensity");
    for expected in [
        "Scene::Density",
        "scripts/plot.py:1 code: print(settings.RainDensity)",
        "settings.json:1 in data:",
        "docs/ARCHITECTURE.md:2 in documentation:",
    ] {
        assert!(answer.contains(expected), "{answer}");
    }
    // The parts of one type are one definition.
    let answer = ask(&root, "explain OrderStore");
    assert!(
        answer.contains("Named where no compiler checks (1):\n  docs/stores.md:1"),
        "{answer}"
    );
    // Where other files define the name too, only strings count, in files that name the
    // definition's type, and they may still mean the other one. A line that writes the
    // type before the name means this one.
    let answer = ask(&root, "explain Level.LoadLevel");
    assert!(
        answer.contains(
            "Named where no compiler checks (2):\n  Game/Console.cs:1 in a string:"
        ) && answer.contains(
            "  docs/levels.md:2 in documentation: `Level.LoadLevel` reads the file.\n  Other files define LoadLevel too, so a string may mean theirs."
        ),
        "{answer}"
    );
    assert!(
        !answer.contains("Game/Menu.cs")
            && !answer.contains("docs/levels.md:1")
            && !answer.contains("docs/levels.md:3"),
        "{answer}"
    );
    // Without a string among the places, none may mean the other definition.
    let answer = ask(&root, "explain Editor.LoadLevel");
    assert!(
        answer
            .contains("Named where no compiler checks (1):\n  docs/levels.md:3 in documentation:")
            && !answer.contains("Other files define"),
        "{answer}"
    );
}

#[test]
fn duplicates_follow_renames_but_keep_operators_literals_and_calls() {
    let root = project(&[
        (
            "cart.rs",
            "fn price(units:i32,rate:i32)->i32 { let cost = units * rate; cost + fee(4) }",
        ),
        (
            "invoice.rs",
            "fn amount(n:i32,r:i32)->i32 { /* migrated */ let total=n*r; total+fee(4) }",
        ),
        (
            "other.rs",
            "fn adjusted(n:i32,r:i32)->i32 { let total=n*r; total+fee(5) }\nfn tax(n:i32,r:i32)->i32 { let total=n*r; total+levy(4) }\nfn credit(n:i32,r:i32)->i32 { let total=n*r; total-fee(4) }",
        ),
        (
            "tests/copy.rs",
            "fn ignored(n:i32,r:i32)->i32 { let total=n*r; total+fee(4) }",
        ),
    ]);
    let answer = ask(&root, "duplicates price");
    assert!(
        answer.contains("cart.rs:1") && answer.contains("invoice.rs:1"),
        "{answer}"
    );
    assert!(
        !answer.contains("other.rs") && !answer.contains("copy.rs"),
        "{answer}"
    );
    std::fs::write(root.path().join("invoice.rs"), "fn amount() {}").unwrap();
    assert!(ask(&root, "duplicates").contains("No matching"));
}

#[test]
fn csharp_constructor_impact_includes_typed_new_and_possible_reflection() {
    let large = format!(
        "//{}\npartial class World {{ public bool IsResting() => true; }}",
        " ".repeat(530_000)
    );
    let root = project(&[
        ("World/Large.cs", &large),
        (
            "World/Route.cs",
            "partial class World {\n private class Query {\n public Query(World world) {}\n public Query Reset() => this;\n }\n Query FindRoute() => new Query(this);\n Query Short() => new(this);\n void Local() { Query q = new(this); }\n}",
        ),
        (
            "Tools/Tests/Route.cs",
            "class Check { void Verify() { typeof(World).GetNestedType(\"Query\"); } }",
        ),
        ("notes.txt", "UnresolvedName"),
    ]);
    let answer = ask(&root, "impact World/Route.cs:3");
    for expected in [
        "FindRoute",
        "Short",
        "Local",
        "test files: 1",
        "Tools/Tests/Route.cs:1",
    ] {
        assert!(answer.contains(expected), "{answer}");
    }
    assert!(!answer.contains("Reset"), "{answer}");
    let by_name = ask(&root, "impact Query");
    assert!(by_name.contains("FindRoute"), "{by_name}");
    let answer = ask(&root, "impact IsResting");
    assert!(answer.contains("World/Large.cs:2"), "{answer}");
    let answer = ask(&root, "impact UnresolvedName");
    assert!(answer.contains("notes.txt:1"), "{answer}");
}

#[test]
fn csharp_connections_follow_namespaces_bases_and_interfaces() {
    let root = project(&[
        (
            "Data/Store.cs",
            "namespace Shop.Data;\npublic interface IStore { void Save(); }\npublic abstract class Base { protected void Note() {} }\npublic partial class Store : Base {}\n",
        ),
        (
            "Data/Store.Actions.cs",
            "namespace Shop.Data;\npublic partial class Store : IStore {\n  public void Save() { Note(); }\n}\n",
        ),
        (
            "Orders/Service.cs",
            "using Shop.Data;\nnamespace Shop.Orders;\npublic class Service {\n  private readonly IStore _store;\n  private Store Own { get; } = new();\n  public void Place() { _store.Save(); }\n  public void Place(int count) { Note(); }
  void Note() {}  public void Direct() { Own.Save(); }\n}\n",
        ),
        (
            "Orders/Other.cs",
            "namespace Shop.Orders { class Other { void Go(Service service) => service.Place(); } }\n",
        ),
    ]);
    let answer = ask(&root, "explain Store.Save");
    assert!(answer.contains("Shop::Data::Base::Note"), "{answer}");
    assert!(
        answer.contains("Used by (1):\n  Shop::Orders::Service::Direct"),
        "{answer}"
    );
    assert!(
        answer.contains("Possibly used by (1):\n  Shop::Orders::Service::Place"),
        "{answer}"
    );
    let answer = ask(&root, "explain Service.Place");
    assert!(answer.contains("Shop::Orders::Other::Go"), "{answer}");
    // Overloads are answered for together.
    assert!(answer.contains("public void Place(int count)"), "{answer}");
    assert!(answer.contains("Shop::Orders::Service::Note"), "{answer}");
}

#[test]
fn csharp_is_followed_as_its_compiler_reads_it() {
    // Each found with tests/csharp_accuracy.py.
    let root = project(&[
        // Another program of the same repository, with a type of the same name.
        ("Away/Usings.cs", "global using Away.Money;"),
        ("Away/Coin.cs", "namespace Away.Money; public class Coin { }"),
        ("Bank/Usings.cs", "global using Shop;"),
        (
            "Bank/Vault.cs",
            "namespace Bank; class Vault { void Add(Coin coin) {} }",
        ),
        (
            "Bank/Teller.cs",
            "using Shop; namespace Bank; class Teller { void Give(Coin coin) {} }",
        ),
        (
            "Shop/Coin.cs",
            "\u{feff}// Notice
namespace Shop;
public enum Metal { Gold, Iron }
public class Coin {
public Metal Metal { get; set; }
public int Worth;
public Coin Twin() => new(Worth);
public Coin(int worth) { Worth = worth; }
}
public static class Coins {
public static readonly Counter<int> Minted = Meter.Create<int>();
public static int Weigh(this Metal metal) => 3;
public static Coin Polish(this Coin coin) => coin;
public static void Weigh(this Stranger stranger) {}
}",
        ),
        (
            "Shop/Till.cs",
            "namespace Shop;
public class Drawer { public void Open() {} public Coin Coin { get; } }
public partial class Till {
private Coin _last;
private bool _locked;
private List<Coin> _coins;
private Drawer _drawer = new Drawer();
void Shut(bool now) { if (now) _drawer.Open(); }
void Lock() { if (_last.Worth > 1) { } else if (!_locked) _last.Twin(); }
void Take(Coin coin) { Metal metal = coin.Metal; Show(coin.Metal.Weigh()); }
void Test(object thing) { if (thing is not Coin coin) return; coin.Twin(); }
void Mint() { Coins.Minted.Add(1); }
void Own() { var coin = _last ?? Coins.Missing; coin.Twin(); }
void Fill() { _last = new(3); }
void Rich() { Show(_coins.Where(coin => coin.Worth > 3).Select(kept => kept.Twin())); }
void Shine(Drawer drawer) { drawer.Coin.Polish().Twin(); }
void Pair() { (Coin first, Coin second) both = Two(); both.first.Twin(); }
Coin Either(bool now) { return now ? _last : _spare; }
void Show(object what) {}
private Coin _spare;
}",
        ),
        (
            "Shop/Till.Rest.cs",
            "namespace Shop;
public partial class Till { void Later() { _drawer.Coin.Twin(); } }",
        ),
        (
            "Shop/Walk.cs",
            "namespace Shop;
public abstract class Walker { public void Visit(object any) {} protected abstract void Visit(Coin coin); }
public class Counting : Walker { protected override void Visit(Coin coin) {} void Go() { Visit(3); } }",
        ),
        (
            "Shop/Purse.cs",
            "namespace Shop;
public sealed class Coins2 : IReadOnlyList<Coin> { public int Size; }
public class Purse {
public Coins2 All => null;
private Dictionary<string, Drawer> _drawers;
private int _wide;
public int Worth;
private const int Heavy = 3;
void Each() { foreach (var kept in All.Where(kept => kept.Worth > 1).ToList()) kept.Twin(); }
void At() { All[0].Twin(); Show(All.Size); }
void Pairs() { foreach (var (name, drawer) in _drawers) drawer.Open(); }
void Out(string key) { if (_drawers.TryGetValue(key, out var drawer)) drawer.Open(); }
bool Pick(int at, out Coin? coin) { coin = null; return false; }
void Picked() { if (!Pick(1, out var found)) return; found.Twin(); }
void Read(Reader reader) { var coin = reader.Read<Coin>(\"x\"); coin.Twin(); }
void Load() { var coin = Json.Load<Coin>(\"x\"); coin.Twin(); }
T Make<T>() => default;
void Made() { var coin = Make<Coin>(); coin.Twin(); }
(Coin, Drawer) Both() => default;
void Split() { var (coin, drawer) = Both(); coin.Twin(); drawer.Open(); }
int Wide(Drawer drawer) { return Sum(drawer.Coin.Worth * _wide, 2); }
string Named(int size) => size switch { Heavy => \"heavy\", _ => \"light\" };
void Change(Coin coin) { var other = coin with { Worth = 4 }; other.Twin(); }
void Give() { Take(new() { Worth = 2 }); }
}",
        ),
    ]);
    let cancel = AtomicBool::new(false);
    let index = project_search::sync(root.path(), &cancel).unwrap();
    let map = Map::new(&index, &cancel).unwrap();
    let mut wrong = Vec::new();
    for (function, expected) in [
        ("Vault::Add", vec!["Coin"]),
        ("Teller::Give", vec!["Coin"]),
        ("Till::Shut", vec!["Drawer::Open", "Till::_drawer"]),
        (
            "Till::Lock",
            vec!["Coin::Twin", "Coin::Worth", "Till::_last", "Till::_locked"],
        ),
        (
            "Till::Take",
            vec!["Coin", "Coin::Metal", "Coins::Weigh", "Metal", "Till::Show"],
        ),
        ("Till::Test", vec!["Coin", "Coin::Twin"]),
        ("Till::Mint", vec!["Coins::Minted"]),
        ("Till::Own", vec!["Coin::Twin", "Till::_last"]),
        ("Till::Fill", vec!["Coin", "Coin::Coin", "Till::_last"]),
        (
            "Till::Rich",
            vec!["Coin::Twin", "Coin::Worth", "Till::Show", "Till::_coins"],
        ),
        (
            "Till::Shine",
            vec!["Coin::Twin", "Coins::Polish", "Drawer", "Drawer::Coin"],
        ),
        (
            "Till::Later",
            vec!["Coin::Twin", "Drawer::Coin", "Till::_drawer"],
        ),
        ("Till::Either", vec!["Coin", "Till::_last", "Till::_spare"]),
        // A collection of the project's own has the items that its base names.
        (
            "Purse::Each",
            vec!["Coin::Twin", "Coin::Worth", "Purse::All"],
        ),
        (
            "Purse::At",
            vec!["Coin::Twin", "Coins2::Size", "Purse::All"],
        ),
        ("Purse::Pairs", vec!["Drawer::Open", "Purse::_drawers"]),
        ("Purse::Out", vec!["Drawer::Open", "Purse::_drawers"]),
        ("Purse::Picked", vec!["Coin::Twin", "Purse::Pick"]),
        // A library's generic method usually gives what it is asked for.
        ("Purse::Read", vec!["Coin", "Coin::Twin"]),
        ("Purse::Load", vec!["Coin", "Coin::Twin"]),
        ("Purse::Made", vec!["Coin", "Coin::Twin", "Purse::Make"]),
        (
            "Purse::Split",
            vec!["Coin::Twin", "Drawer::Open", "Purse::Both"],
        ),
        (
            "Purse::Wide",
            vec!["Coin::Worth", "Drawer", "Drawer::Coin", "Purse::_wide"],
        ),
        ("Purse::Named", vec!["Purse::Heavy"]),
        ("Purse::Change", vec!["Coin", "Coin::Twin", "Coin::Worth"]),
        // Not `Purse::Worth`: which type is made takes a compiler here.
        ("Purse::Give", vec![]),
        // Which overload is called takes a compiler, so neither is certain.
        ("Counting::Go", vec![]),
        ("Coin::Twin", vec!["Coin", "Coin::Coin", "Coin::Worth"]),
    ] {
        let mut found: Vec<_> = map
            .find(function)
            .unwrap()
            .iter()
            .flat_map(|symbol| map.uses(symbol).unwrap())
            .filter(|(_, _, sure)| *sure)
            .map(|(used, ..)| used.label().replace("Shop::", ""))
            .collect();
        found.sort();
        found.dedup();
        if found != expected {
            wrong.push(format!("{function}\n  {found:?}\n  {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    for method in ["Counting.Visit", "Walker.Visit"] {
        let answer = ask(&root, &format!("explain {method}"));
        assert!(
            answer.contains("Possibly used by (1):\n  Shop::Counting::Go"),
            "{answer}"
        );
    }
    // A field in the middle of a path has its user, too.
    assert!(ask(&root, "explain Till._drawer").contains("Shop::Till::Later"));
}

#[test]
fn script_and_python_connections_follow_imports() {
    let root = project(&[
        (
            "web/store.ts",
            "export default class Store { save() {} }\nexport function open(): Store { return new Store() }\n",
        ),
        ("web/index.ts", "export { open as start } from './store'\n"),
        (
            "web/app.tsx",
            "import { start } from '.'\nimport Keeper from './store'\nexport const run = () => { start().save() }\nconst other = (keeper: Keeper) => keeper.save()\n",
        ),
        (
            "app/store.py",
            "class Base:\n    def save(self): pass\n    def archive(self): pass\nclass Store(Base): pass\n",
        ),
        (
            "app/main.py",
            "from store import Store\ndef run():\n    store = Store()\n    store.save()\ndef guess(store):\n    store.save()\n    store.archive()\n",
        ),
    ]);
    let answer = ask(&root, "explain web/store.ts:1");
    assert!(answer.contains("save"), "{answer}");
    let answer = ask(&root, "explain store.Store.save");
    assert!(answer.contains("web::app::run  web/app.tsx:3"), "{answer}");
    assert!(
        answer.contains("web::app::other  web/app.tsx:4"),
        "{answer}"
    );
    let answer = ask(&root, "explain Base.save");
    assert!(
        answer.contains("Used by (1):\n  app::main::run"),
        "{answer}"
    );
    assert!(!answer.contains("guess"), "{answer}");
    let answer = ask(&root, "explain Base.archive");
    assert!(
        answer.contains("Possibly used by (1):\n  app::main::guess"),
        "{answer}"
    );
}

#[test]
fn php_namespaces_and_wordpress_hooks_connect_files() {
    let root = project(&[
        (
            "src/Store/Orders.php",
            "<?php\nnamespace Shop\\Store;\n\nclass Orders\n{\n    public function find(int $id): Order { return new Order(); }\n}\n",
        ),
        (
            "src/Store/Order.php",
            "<?php\nnamespace Shop\\Store;\n\nclass Order\n{\n    public function close(): void {}\n}\n",
        ),
        (
            "src/Mail/Sender.php",
            "<?php\nnamespace Shop\\Mail;\n\nuse Shop\\Store\\Orders;\n\nclass Sender\n{\n    private Orders $orders;\n\n    public function register(): void\n    {\n        add_action('save_post', [$this, 'on_save']);\n    }\n\n    public function on_save(int $id): void\n    {\n        $this->orders->find($id)->close();\n    }\n}\n",
        ),
        (
            "theme/functions.php",
            "<?php\nadd_filter('the_title', 'shop_title');\n\nfunction shop_title($title)\n{\n    return shop_clean($title);\n}\n",
        ),
        (
            "theme/helpers.php",
            "<?php\nfunction shop_clean($text) { return trim($text); }\n",
        ),
        (
            "wp-includes/post.php",
            "<?php\nfunction wp_insert_post($post)\n{\n    do_action('save_post', $post);\n}\n",
        ),
    ]);
    let answer = ask(&root, "explain Order.close");
    assert!(answer.contains("Shop::Mail::Sender::on_save"), "{answer}");
    let answer = ask(&root, "explain shop_clean");
    assert!(
        answer.contains("shop_title  theme/functions.php:6"),
        "{answer}"
    );
    let answer = ask(&root, "explain hook save_post");
    assert!(answer.contains("on_save"), "{answer}");
    assert!(answer.contains("wp_insert_post"), "{answer}");
    let answer = ask(&root, "impact Sender.on_save");
    assert!(answer.contains("wp_insert_post"), "{answer}");
    let answer = ask(&root, "explain shop_title");
    assert!(answer.contains("the_title"), "{answer}");
}

#[test]
fn the_memory_map_shows_files_their_uses_and_learned_facts() {
    let root = project(&[
        (
            "src/main.rs",
            "mod store;\nmod shop;\nfn main() { shop::buy(); }\n",
        ),
        ("src/store.rs", "/// Keeps orders.\npub fn save() {}\n"),
        (
            "src/shop.rs",
            "use crate::store::save;\npub fn buy() {\n    save();\n}\n",
        ),
    ]);
    ask(
        &root,
        "learn orders | Orders are kept by save in src/store.rs:2.",
    );
    let graph = graph(root.path(), &AtomicBool::new(false)).unwrap();
    let paths: Vec<&str> = graph.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, ["src/main.rs", "src/shop.rs", "src/store.rs"]);
    assert_eq!(graph.uses, [(0, 1), (1, 2)]);
    assert_eq!(graph.facts.len(), 1);
    assert_eq!(graph.facts[0].subject, "orders");
    assert_eq!(graph.facts[0].files, [2]);
    assert!(!graph.facts[0].changed);
    assert_eq!(graph.left_out, 0);
}

#[test]
fn feedback_about_siecode_is_kept_for_the_user() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("lib.rs"), "pub fn save() {}\n").unwrap();
    let answer = command(
        root.path(),
        "feedback find | The answer listed 87 definitions; the one I needed was 11th.",
    )
    .unwrap();
    assert!(answer.starts_with("Kept in"), "{answer}");
    assert!(command(root.path(), "feedback find").is_err());
    let kept = std::fs::read_to_string(root.path().join(crate::memory::FEEDBACK)).unwrap();
    assert!(kept.starts_with("## "), "{kept}");
    assert!(
        kept.contains(" command line: find\n\nThe answer listed 87 definitions"),
        "{kept}"
    );
}

#[test]
fn learned_facts_come_back_with_the_code_they_cite() {
    let root = project(&[(
        "theme/functions.php",
        "<?php\nfunction shop_title($title)\n{\n    return get_option('shop_title_suffix') . $title;\n}\n",
    )]);
    let cancel = AtomicBool::new(false);
    let learned = query(
        root.path(),
        "learn",
        "title suffix",
        "The suffix is the option shop_title_suffix, set in Settings > Shop (theme/functions.php:4).",
        "codex",
        &cancel,
    )
    .unwrap();
    assert_eq!(learned, "Learned #1, with evidence theme/functions.php:4.");
    let answer = ask(&root, "explain shop_title");
    assert!(
        answer.starts_with("Learned (1):\n  #1 title suffix: The suffix is the option"),
        "{answer}"
    );
    assert!(
        answer.contains("[cited lines unchanged; basis unspecified; codex, "),
        "{answer}"
    );
    assert!(
        answer.contains("fn shop_title  theme/functions.php:2-5"),
        "{answer}"
    );
    let answer = ask(&root, "find suffix settings");
    assert!(answer.contains("Learned (1):"), "{answer}");
    let path = root.path().join("theme/functions.php");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("shop_title_suffix", "shop_suffix");
    std::fs::write(&path, text).unwrap();
    let answer = ask(&root, "explain theme/functions.php");
    assert!(
        answer.contains("CHECK: theme/functions.php:4 changed since"),
        "{answer}"
    );
    assert!(ask(&root, "impact shop_title").starts_with("Learned (1):"));
    assert_eq!(
        ask(&root, "forget 1 | the option was renamed"),
        "Forgot #1."
    );
    assert!(!ask(&root, "explain shop_title").contains("Learned"));
}

#[test]
fn agents_are_told_what_the_map_does_not_read() {
    let root = project(&[("src/main.rs", "fn main() {}\n")]);
    assert_eq!(coverage(root.path()), "");
    std::fs::write(root.path().join("site.css"), "body {}").unwrap();
    std::fs::write(root.path().join("page.css"), "p {}").unwrap();
    std::fs::write(root.path().join("notes.md"), "# Notes").unwrap();
    let told = coverage(root.path());
    assert!(
        told.contains("understand 1 of this project's 4 text files"),
        "{told}"
    );
    assert!(told.contains("(.css 2, .md 1)"), "{told}");
}

#[test]
fn the_right_name_under_a_wrong_type_is_answered_and_said() {
    let root = project(&[
        (
            "src/main.rs",
            "mod index;\nmod other;\nfn main() { index::refresh(); }\n",
        ),
        ("src/index.rs", "pub fn refresh() {}\npub fn close() {}\n"),
        (
            "src/other.rs",
            "pub fn close() {}\nfn note() { /* refresh */ }\n",
        ),
    ]);
    let answer = ask(&root, "explain other::refresh");
    assert!(
        answer.starts_with(
            "Nothing is called other::refresh. This is the only definition named refresh:\n\n\
             fn index::refresh  src/index.rs:1"
        ),
        "{answer}"
    );
    assert!(answer.contains("Used by (1):\n  main"), "{answer}");
    let answer = ask(&root, "impact Other.refresh");
    assert!(
        answer.contains("Directly affected (1):\n  main"),
        "{answer}"
    );
    let several = ask(&root, "explain main::close");
    assert!(
        several.starts_with("Nothing is called main::close. 2 definitions match close."),
        "{several}"
    );
    let similar = ask(&root, "explain refres");
    assert!(
        similar.contains("Similar names:\n  fn index::refresh"),
        "{similar}"
    );
}

#[test]
fn a_large_project_is_shown_as_its_folders_in_two_levels() {
    let mut files = vec![
        (
            "app/Main.cs".to_owned(),
            "class Main { Warehouse.Order order; Invoice invoice; }".to_owned(),
        ),
        (
            "app/ui/Panel.cs".into(),
            "namespace Ui { class Panel { Warehouse.Order order; } class Local {} }".into(),
        ),
        (
            "warehouse/Order.cs".into(),
            "namespace Warehouse { public partial class Order { } }".into(),
        ),
        (
            "warehouse/OrderParts.cs".into(),
            "namespace Warehouse { public partial class Order { } }".into(),
        ),
        (
            "warehouse/sales/Invoice.cs".into(),
            "namespace Warehouse { public class Invoice { Order order; } }".into(),
        ),
        (
            "warehouse/returns/Refund.cs".into(),
            "namespace Warehouse { public class Refund { Invoice invoice; } }".into(),
        ),
        (
            "old/archive/Order.cs".into(),
            "namespace Old { class Order { Invoice invoice; } class Twice { } }".into(),
        ),
        ("art/ship.svg".into(), "<svg></svg>".into()),
        ("notes.md".into(), "# Notes".into()),
    ];
    for at in 0..60 {
        files.push((
            format!("tests/more/Check{at}.cs"),
            format!("class Check{at} {{ Warehouse.Refund refund; }}"),
        ));
    }
    let files: Vec<_> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let root = project(&files);
    let answer = ask(&root, "overview");
    let expected = "\
app/  2 files, 2 lines; uses warehouse
  files: Main.cs (1)
  app/ui/  1 files, 1 lines; uses warehouse
old/ (archive)  1 files, 1 lines
tests/ (tests)  60 files, 60 lines
warehouse/  4 files, 4 lines: Order, Invoice
  files: Order.cs (1), OrderParts.cs (1)
  warehouse/returns/  1 files, 1 lines; uses warehouse/sales
  warehouse/sales/  1 files, 1 lines: Invoice; uses warehouse
Without code: art/ (1)
Files directly here (1): notes.md
";
    assert!(answer.contains(expected), "{answer}");
}

#[test]
fn impact_names_the_nearest_tests_first_and_groups_many_users_by_file() {
    let mut far = String::from("use crate::core::step;\npub fn near() { step(); }\n");
    let mut tests = String::from("use crate::far::*;\n");
    for at in 0..30 {
        far.push_str(&format!("pub fn far_{at}() {{ near(); }}\n"));
        tests.push_str(&format!("#[test]\nfn a_far_{at}() {{ far_{at}(); }}\n"));
    }
    let root = project(&[
        (
            "src/main.rs",
            "mod core;\nmod far;\nmod a_tests;\nfn main() {}\n",
        ),
        (
            "src/core.rs",
            "pub fn step() {}\n#[cfg(test)]\nmod tests {\n#[test]\nfn z_direct() { super::step(); }\n}\n",
        ),
        ("src/far.rs", &far),
        ("src/a_tests.rs", &tests),
    ]);
    let answer = ask(&root, "impact core::step");
    let tests = answer.split_once("Tests that reach it (20):\n").unwrap().1;
    assert!(tests.starts_with("  core::tests::z_direct"), "{answer}");
    assert!(
        answer.contains("11 more tests in the same files\n"),
        "{answer}"
    );
    assert!(
        answer.contains(
            "Through those, 2 steps away (30, by file):\n  src/far.rs  far_0:3, far_1:4, "
        ),
        "{answer}"
    );
    assert!(answer.contains(" and 25 more\n"), "{answer}");
}

#[test]
fn the_files_of_tests_that_are_not_listed_are_named() {
    let mut files = vec![
        (
            "src/main.rs".to_owned(),
            "mod core;\nfn main() {}\n".to_owned(),
        ),
        ("src/core.rs".to_owned(), "pub fn step() {}\n".to_owned()),
    ];
    let test = |name: &str| format!("use crate::core::step;\n#[test]\nfn {name}() {{ step(); }}\n");
    for at in 10..33 {
        files.push((format!("src/checks/t{at}.rs"), test(&format!("t{at}"))));
    }
    files.push(("src/z.rs".into(), test("z")));
    let answer = |files: &[(String, String)]| {
        let files: Vec<_> = files
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        ask(&project(&files), "impact core::step")
    };
    let many = answer(&files);
    assert!(many.contains("Tests that reach it (20):"), "{many}");
    assert!(
        many.contains("  4 more tests, also in src/checks/ t30.rs, t31.rs, t32.rs; src/z.rs\n"),
        "{many}"
    );
    // At most 40 files are named.
    for at in 33..70 {
        files.push((format!("src/checks/t{at}.rs"), test(&format!("t{at}"))));
    }
    let more = answer(&files);
    assert!(
        more.contains("  41 more tests, also in src/checks/ t30.rs, "),
        "{more}"
    );
    assert!(more.contains(" and 1 more file\n"), "{more}");
}

#[test]
fn a_test_that_its_own_program_calls_is_a_test_and_not_a_helper() {
    let root = project(&[
        (
            "Shop/Till.cs",
            "class Till { public void Open() { Turn(); } void Turn() { Unlock(); } void Unlock() { Key(); } void Key() {} }",
        ),
        (
            "Checks/OpenTests.cs",
            "static class OpenTests { public static void Run() { Till till = Make(); till.Open(); } static Till Make() => new Till(); }",
        ),
        (
            "Checks/KeyTests.cs",
            "static class KeyTests { public static void Run() { Ready(new Till()); } static void Ready(Till till) { till.Open(); } }",
        ),
        ("Checks/Program.cs", "OpenTests.Run();\nKeyTests.Run();\n"),
        (
            "More/MainTests.cs",
            "static class MainTests { static void Main() { Opens(); } static void Opens() { new Till().Open(); } }",
        ),
    ]);
    // Its helper leads on to the test that calls it.
    let near = ask(&root, "impact Till.Open");
    assert!(near.contains("Tests that reach it (3):"), "{near}");
    for test in ["OpenTests::Run", "KeyTests::Run", "MainTests::Opens"] {
        assert!(near.contains(&format!("  {test}  ")), "{near}");
    }
    // At the last step the helper itself is what is known.
    let far = ask(&root, "impact Till.Key");
    assert!(!far.contains("No tests found"), "{far}");
    for test in ["OpenTests::Run", "KeyTests::Ready", "MainTests::Opens"] {
        assert!(far.contains(&format!("  {test}  ")), "{far}");
    }
}

#[test]
fn each_of_several_targets_is_told_as_much_as_alone() {
    let mut files = vec![(
        "src/main.rs".to_owned(),
        "mod core;\nfn main() {}\n".to_owned(),
    )];
    files.push((
        "src/core.rs".into(),
        "pub fn first() {}\npub fn second() {}\n".into(),
    ));
    for (name, group) in [("first", "a"), ("second", "b")] {
        // Two in each of 20 files, which is more than are named one by one.
        for at in 0..20 {
            files.push((
                format!("src/{group}{at:02}.rs"),
                format!(
                    "use crate::core::{name};\npub fn one() {{ {name}(); }}\npub fn two() {{ {name}(); }}\n"
                ),
            ));
        }
    }
    let files: Vec<_> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let root = project(&files);
    // The rows of one target, by its number in a batch.
    let direct = |answer: &str, number: &str| -> Vec<String> {
        let rows = answer.split_once(", by file):\n").unwrap().1.lines();
        rows.take_while(|line| line.starts_with("  "))
            .filter_map(|line| match line.trim().split_once("] ") {
                Some((numbers, row)) => numbers.contains(number).then_some(row),
                None => Some(line.trim()),
            })
            .map(str::to_owned)
            .collect()
    };
    let both = ask(&root, "impact [core::first, core::second]");
    assert!(both.contains("Directly affected (80, by file):"), "{both}");
    for (number, name) in [("1", "core::first"), ("2", "core::second")] {
        let alone = direct(&ask(&root, &format!("impact {name}")), "");
        assert_eq!(alone.len(), 16, "{alone:?}");
        assert_eq!(alone[15], "… and 5 more files");
        assert_eq!(direct(&both, number), alone, "{both}");
    }
    assert!(both.contains("  [1, 2] … and 5 more files\n"), "{both}");
}

#[test]
fn a_copy_in_a_scratch_folder_does_not_pass_for_the_definition() {
    let cart = "class Cart {\n    void Total() {}\n    void Run() { Total(); }\n}\n";
    let root = project(&[(".tmp/Cart.before.cs", cart), ("Cart.cs", cart)]);
    project_search::tests::track(root.path(), &["Cart.cs"]);
    for operation in ["explain", "impact"] {
        let answer = ask(&root, &format!("{operation} Cart.Total"));
        assert!(answer.contains("Cart.cs:2"), "{answer}");
        assert!(!answer.contains(".tmp"), "{answer}");
    }
    let found = ask(&root, "find total");
    let own = found.find("  Cart.cs:3").unwrap();
    assert!(own < found.find(".tmp/Cart.before.cs").unwrap(), "{found}");
    let copy = ask(&root, "overview .tmp/Cart.before.cs");
    assert!(copy.contains("searched only as text"), "{copy}");
}

#[test]
fn unread_scratch_is_named_by_the_overview_and_not_as_missing_code() {
    let root = project(&[("src/main.rs", "fn main() {}\n")]);
    project_search::tests::track(root.path(), &["src"]);
    std::fs::create_dir(root.path().join("temp")).unwrap();
    // More text than scratch may take, in files that would each be read whole.
    let filler = "// zebra\n".repeat(110_000);
    for at in 0..9 {
        std::fs::write(root.path().join(format!("temp/{at}.rs")), &filler).unwrap();
    }
    let overview = ask(&root, "overview");
    assert!(
        overview
            .contains("past the 8 MB kept for temporary work that Git does not track: temp/8.rs."),
        "{overview}"
    );
    assert!(!overview.contains("not read all code"), "{overview}");
    assert!(!ask(&root, "impact main").contains("not read all code"));
    assert_eq!(coverage(root.path()), "");
    let missing = ask(&root, "find giraffe");
    assert!(missing.contains("plain text: temp/8.rs."), "{missing}");
}

#[test]
fn a_types_name_means_the_type_and_not_its_constructor() {
    let root = tempfile::tempdir().unwrap();
    let world = "class World {\n World(int x) { Tick(); }\n void Tick() {}\n}\n";
    std::fs::write(root.path().join("World.cs"), world).unwrap();
    let ask = |target: &str| {
        let cancel = AtomicBool::new(false);
        query(root.path(), "explain", target, "", "test", &cancel).unwrap()
    };
    assert!(ask("World").starts_with("class World"), "{}", ask("World"));
    let constructor = ask("World.World");
    assert!(constructor.starts_with("method"), "{constructor}");
}

#[test]
fn files_that_are_not_code_are_found_by_name() {
    let root = project(&[("src/main.rs", "fn main() { play(\"gale.ogg\"); }\n")]);
    std::fs::write(root.path().join("gale.ogg"), b"OggS\0\x02\0\0").unwrap();
    std::fs::write(root.path().join("nightingale.txt"), "a bird").unwrap();
    let found = ask(&root, "find gale");
    assert!(
        found.contains("Files so named (1):\n  gale.ogg (not text)"),
        "{found}"
    );
    assert!(found.contains("src/main.rs:1"), "{found}");
    let all = ask(&root, "overview");
    assert!(
        all.contains("Other files (2):\n  gale.ogg (not text)\n  nightingale.txt"),
        "{all}"
    );
    assert!(ask(&root, "overview gale.ogg").starts_with("gale.ogg (not text)."));
    assert!(!coverage(root.path()).contains(".ogg"));
    assert_eq!(
        name_words("SoftShadow-low.fx"),
        ["softshadow-low.fx", "shadow-low.fx", "low.fx", "fx"]
    );
}

#[test]
fn a_name_in_large_data_is_found_in_its_outline() {
    let swords: serde_json::Map<_, _> = (0..9_000)
        .map(|at| {
            (
                format!("sword_{at}"),
                serde_json::json!({"Notes":"x".repeat(60)}),
            )
        })
        .collect();
    let root = project(&[("src/main.rs", "fn main() {}\n")]);
    std::fs::write(
        root.path().join("items.json"),
        serde_json::Value::Object(swords).to_string(),
    )
    .unwrap();
    let found = ask(&root, "find sword_1");
    assert!(found.contains("items.json (outline)"), "{found}");
}

#[test]
fn an_empty_answer_names_what_was_not_read() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("main.rs"), "fn main() {}").unwrap();
    let ask = |operation: &str| {
        let cancel = AtomicBool::new(false);
        query(root.path(), operation, "zebra", "", "test", &cancel).unwrap()
    };
    assert!(ask("find").contains("Nothing in the project mentions zebra."));
    // Past the beginning, which is what the outline of such a file holds.
    let filler = "horse\n".repeat(30) + &"zebra ".repeat(100_000);
    std::fs::write(root.path().join("herd.json"), &filler).unwrap();
    let found = ask("find");
    assert!(found.contains("plain text: herd.json."), "{found}");
    assert!(!ask("impact").contains("herd.json"));
    let told = coverage(root.path());
    assert!(told.contains("plain text: herd.json."), "{told}");
    // Code over the file tools' own limit is the only code left out.
    std::fs::write(root.path().join("herd.rs"), filler.repeat(6)).unwrap();
    let found = ask("impact");
    assert!(found.contains("not read all code: herd.rs"), "{found}");
}

/// Write what every function uses, for tests/map_accuracy.py and tests/csharp_accuracy.py.
#[test]
#[ignore = "a measurement, not a check"]
fn write_links() {
    let project = std::env::var("SIECODE_MAP_PROJECT").unwrap();
    let cancel = AtomicBool::new(false);
    let index = project_search::sync(Path::new(&project), &cancel).unwrap();
    let map = Map::new(&index, &cancel).unwrap();
    for symbol in map.symbols("s.kind IN ('fn', 'method')", []).unwrap() {
        println!("fn\t{}\t{}:{}", symbol.full(), symbol.path, symbol.line);
        for (used, line, sure) in map.uses(&symbol).unwrap() {
            let what = if used.is_function() { "link" } else { "uses" };
            println!(
                "{what}\t{}\t{}\t{sure}\t{}:{line}\t{}",
                symbol.full(),
                used.full(),
                symbol.path,
                used.kind
            );
        }
    }
}
