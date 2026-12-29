// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

/// Each link as `from kind target name`, with steps separated by spaces.
fn links(path: &str, text: &str) -> Vec<String> {
    let parsed = parse(path, text);
    parsed
        .links
        .iter()
        .map(|link| {
            let from = link
                .from
                .map_or("", |from| parsed.definitions[from].name.as_str());
            let target = link.target.replace('\t', " ");
            format!("{from} {} {target} {}", link.kind, link.name)
        })
        .collect()
}

fn has(links: &[String], wanted: &str) {
    assert!(
        links.iter().any(|link| link == wanted),
        "{wanted}\n{links:#?}"
    );
}

#[test]
fn a_file_description_is_found_after_its_license() {
    let doc = |path: &str, text: &str| parse(path, text).doc;
    let notice = "// Copyright (C) 2026 Someone\n// SPDX-License-Identifier: MIT\n\n";
    for text in [
        "//! Keeps the log.\n//! Every line.\n\nfn a() {}\n".to_owned(),
        format!("{notice}//! Keeps the log.\n//! Every line.\n\nfn a() {{}}\n"),
        format!("{notice}//! Keeps the log.\n//! Every line.\n\nfn a() {{}}\n")
            .replace('\n', "\r\n"),
        "/* Copyright 2026 Someone */\n//! Keeps the log.\n//! Every line.\nfn a() {}\n".to_owned(),
    ] {
        assert!(
            doc("src/a.rs", &text).starts_with("Keeps the log."),
            "{text}"
        );
    }
    let python = "#!/usr/bin/env python\n# Copyright 2026 Someone\n\n\"\"\"Reads the log.\n\nMore.\n\"\"\"\n";
    assert_eq!(doc("a.py", python), "Reads the log.");
    assert_eq!(doc("a.py", &python.replace('\n', "\r\n")), "Reads the log.");
    let script = "/*!\n * Copyright 2026 Someone\n */\n\n/**\n * Shows the log.\n */\n\nexport function a() {}\n";
    assert_eq!(doc("a.ts", script), "Shows the log.");
    assert_eq!(
        doc(
            "a.ts",
            &format!("{notice}/* Shows the log. */\n\nlet a = 1;\n")
        ),
        "Shows the log."
    );
    // The description of the first definition is not that of the file, nor is the license.
    assert_eq!(doc("a.ts", "/** Adds. */\nexport function a() {}\n"), "");
    assert_eq!(
        doc("a.ts", "/* Copyright 2026 Someone */\n\nlet a = 1;\n"),
        ""
    );
    assert_eq!(doc("a.rs", &format!("{notice}fn a() {{}}\n")), "");
}

fn definition<'a>(parsed: &'a Parsed, name: &str) -> &'a Definition {
    parsed
        .definitions
        .iter()
        .find(|definition| definition.name == name)
        .unwrap_or_else(|| panic!("{name} is not defined"))
}

#[test]
fn rust_paths_receivers_and_bindings_are_followed() {
    let links = links(
        "src/desktop/shell.rs",
        r##"
use crate::{journal::Journal, memory};
use super::theme;
mod inner { pub fn deep() {} }
struct App { journal: Journal, name: String }
impl App {
    fn new() -> Self { Self { journal: Journal::open(), name: r#"memory::fake("#.into() } }
    fn go<'a>(&'a self, other: &mut App) -> Result<(), String> {
        // memory::comment();
        self.journal.append('"', memory::database()?);
        other.close();
        let app = App::new();
        app.close();
        let error = 1;
        x.map_err(error);
        y.map_err(report);
        theme::draw(inner::deep());
        match z { Err(report) => report.len(), _ => 0 };
        if let Some(item) = app.find() { item.close(); }
        Ok(())
    }
    fn close(&self) {}
}
fn report() {}
"##,
    );
    let app = "crate::desktop::shell::App";
    has(&links, &format!("go method ={app} .journal append"));
    has(&links, "go call crate::memory::database database");
    has(&links, &format!("go method ={app} close"));
    has(&links, &format!("go method {app}::new() close"));
    has(&links, &format!("go method {app}::new() .find() ? close"));
    has(&links, "go call crate::desktop::theme::draw draw");
    has(&links, "go call crate::desktop::shell::inner::deep deep");
    has(&links, "go use crate::desktop::shell::report report");
    let report = links.iter().filter(|link| link.ends_with(" report"));
    assert_eq!(report.count(), 1, "a match arm binds its own name");
    assert!(!links.iter().any(|link| link.contains("fake")));
    assert!(!links.iter().any(|link| link.contains("comment")));
}

#[test]
fn rust_tests_and_implementations_elsewhere_keep_their_owner() {
    let text = "use crate::agent::Agent;\nimpl Agent {\n    fn run(&self) { helper(); }\n}\nfn helper() {}\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn works() { helper(); }\n}\n";
    let parsed = parse("src/main.rs", text);
    let run = definition(&parsed, "run");
    assert_eq!(
        (run.scope.as_str(), run.kind),
        ("crate::agent::Agent", "method")
    );
    assert!(definition(&parsed, "works").test);
    let links = links("src/main.rs", text);
    has(&links, "run call crate::helper helper");
    has(&links, "works call crate::helper helper");
}

#[test]
fn python_names_that_one_assignment_unpacks_are_all_defined() {
    let text = "ROWS, COLUMNS = 1, 2\nclass Page:\n    left, right = 1, 2\n    def run(self):\n        first, last = 1, 2\n";
    let parsed = parse("page.py", text);
    let found: Vec<_> = parsed
        .definitions
        .iter()
        .map(|definition| (definition.name.as_str(), definition.kind))
        .collect();
    let expected = [
        ("ROWS", "const"),
        ("COLUMNS", "const"),
        ("Page", "class"),
        ("left", "field"),
        ("right", "field"),
        ("run", "method"),
    ];
    assert_eq!(found, expected);
}

#[test]
fn python_modules_classes_and_fields_are_followed() {
    let text = r#""""Runs things."""
import core, json
from memory_engine import Store as Archive
from .local import helper

class Runner(core.Base):
    def __init__(self, store: Archive):
        self.store = store
        self.window = core.Window(1)

    def run(self):
        """Do it."""
        self.window.append("core.fake()")
        self.store.save(key=helper)
        self.stop()
        print(f"state {self.stop()}")
        return [item.close() for item in json.loads("[]")]

    def stop(self): pass

def main():
    runner = Runner(None)
    runner.run()
"#;
    let parsed = parse("app/runner.py", text);
    assert_eq!(parsed.doc, "Runs things.");
    assert_eq!(definition(&parsed, "run").doc, "Do it.");
    let window = definition(&parsed, "window");
    assert_eq!(window.kind, "field");
    assert_eq!(window.returns, "py::app::core::Window|py::core::Window()");
    let links = links("app/runner.py", text);
    let runner = "py::app::runner::Runner";
    has(&links, &format!("run method ={runner} .window append"));
    let stops = format!("run method ={runner} stop");
    assert_eq!(links.iter().filter(|link| **link == stops).count(), 2);
    has(&links, "run use py::app::local::helper helper");
    has(&links, &format!("main method {runner}() run"));
    has(
        &links,
        "Runner implements py::app::core::Base|py::core::Base Base",
    );
    assert!(!links.iter().any(|link| link.contains("fake")));
}

#[test]
fn a_byte_order_mark_does_not_hide_the_first_statement() {
    let parsed = parse(
        "a.cs",
        "\u{feff}// Notice\nnamespace Shop;\nclass Till { }\n",
    );
    assert_eq!(definition(&parsed, "Till").scope, "cs::Shop");
    let parsed = parse("a.cs", "\u{feff}using Shop.Data;\nclass Till { }\n");
    assert_eq!(parsed.imports[0].target, "cs::Shop::Data");
    let links = links("src/a.rs", "\u{feff}use crate::b::c;\nfn a() { c(); }\n");
    has(&links, "a call crate::b::c c");
}

#[test]
fn csharp_type_arguments_of_a_method_are_followed() {
    let text = "namespace Shop;
class Till {
    void Open(Drawer drawer) {
        drawer.Fill<Coin>().With<Note, List<Stamp>>(3);
        Count<Receipt>();
        if (drawer.Left < drawer.Right && drawer.Right > (1)) { }
    }
}";
    let links = links("Till.cs", text);
    for name in ["Coin", "Note", "Stamp", "Receipt"] {
        has(&links, &format!("Open type ~{name} {name}"));
    }
    has(&links, "Open method =~Drawer Fill");
}

#[test]
fn csharp_types_members_and_locals_are_followed() {
    let text = r#"using System;
using Shop.Data;
namespace Shop.Orders;

/// <summary>Takes orders.</summary>
public sealed class OrderService(ILogger logger) : ServiceBase, IOrders<Order>
{
    private readonly Store _store = new Store("_store.Fake()");
    public Order? Last { get; private set; }
    public int Count => _store.Count();

    public OrderService(Store store) : base(store) { _store = store; }

    [Fact]
    public async Task<Order> Place(string name, List<Item> items)
    {
        // _store.Comment();
        var order = new Order { Name = Clean(name), Total = 3 };
        foreach (var item in items) { item.Reserve(); }
        if (Find(name) is Order old) { old.Cancel(); }
        Store other = _store;
        other.Save(order);
        await _store.SaveAsync<Order>(order);
        items.Select(x => x.Price).Where(Cheap);
        Console.WriteLine($"placed {order.Describe()} {{x}}");
        logger.Log(name: name);
        return order;
        static bool Cheap(int price) => price < 3;
    }

    private static string Clean(string value) => value.Trim();
}
public enum State { Open, Closed = 2 }
public record Item(string Name, Store From);
"#;
    let parsed = parse("Orders/OrderService.cs", text);
    let service = definition(&parsed, "OrderService");
    assert_eq!(service.scope, "cs::Shop::Orders");
    assert_eq!(service.doc, "Takes orders.");
    let place = definition(&parsed, "Place");
    assert_eq!((place.kind, place.test), ("method", true));
    assert_eq!(
        place.returns,
        "~Task<cs::Shop::Orders::Order>".replace("cs::Shop::Orders::", "~")
    );
    assert_eq!(definition(&parsed, "Last").returns, "~Order?");
    assert_eq!(definition(&parsed, "Closed").kind, "variant");
    assert_eq!(definition(&parsed, "From").returns, "~Store");
    assert_eq!(definition(&parsed, "Cheap").kind, "fn");
    let links = links("Orders/OrderService.cs", text);
    let own = "cs::Shop::Orders::OrderService";
    has(&links, "OrderService implements ~ServiceBase ServiceBase");
    has(&links, &format!("Count method {own}::_store Count"));
    has(&links, &format!("Place call {own}::Clean Clean"));
    has(&links, "Place call ~Order Order");
    has(&links, "Place field =~Order Name");
    has(
        &links,
        "Place method =~List<cs::Shop::Orders::Item> each Reserve",
    );
    has(&links, "Place method =~Order Cancel");
    has(&links, "Place method =~Store Save");
    has(&links, &format!("Place method {own}::_store SaveAsync"));
    has(&links, "Place method =~Order Describe");
    has(&links, &format!("Place method {own}::logger Log"));
    has(&links, &format!("Place use {own}::Place::Cheap Cheap"));
    assert!(!links.iter().any(|link| link.contains("Fake")));
    assert!(!links.iter().any(|link| link.contains("Comment")));
}

#[test]
fn typescript_imports_classes_and_functions_are_followed() {
    let text = r#"import React, { useState as state } from 'react'
import Api, { type Item, load as fetchItems } from '../api/client.js'
import * as util from './util'
export * from './types'

/** Keeps items. */
export class Store extends Base implements Keeper {
  items: Item[] = []
  #api = new Api()
  constructor(private readonly log: util.Logger) { super() }
  async refresh(): Promise<void> {
    // this.fake()
    const items = await fetchItems(`x ${util.clean("util.no()")}`)
    this.#api.ping()
    this.log.write(items)
    for (const item of this.items) item.touch()
    this.items.forEach(item => item.render())
    if (/this\.gone\(/.test('x')) this.refresh()
  }
}

export const total = (items: Item[]): number => items.reduce(add, 0)
function add(a: number, b: number) { return a + b }
export default function App({ store }: Props) {
  const save = async () => { await store.save() }
  const own = new Store(null)
  own.refresh()
  return <Panel onClick={save}>Don't {total(own.items)}</Panel>
}
const helpers = { open() { add(1, 2) }, shut: () => add(3, 4) }
helpers.open()
"#;
    let parsed = parse("src/ui/App.tsx", text);
    let store = definition(&parsed, "Store");
    assert_eq!(
        (store.scope.as_str(), store.kind),
        ("js::src::ui::App", "class")
    );
    assert_eq!(store.doc, "Keeps items.");
    assert_eq!(
        definition(&parsed, "log").returns,
        "js::src::ui::util::Logger"
    );
    let links = links("src/ui/App.tsx", text);
    let store = "js::src::ui::App::Store";
    has(&links, "refresh call js::src::api::client::load load");
    has(&links, "refresh call js::src::ui::util::clean clean");
    has(&links, &format!("refresh method ={store} .#api ping"));
    has(&links, &format!("refresh method ={store} .log write"));
    has(&links, &format!("refresh method ={store} .items [] touch"));
    has(&links, &format!("refresh method ={store} refresh"));
    has(&links, "total use js::src::ui::App::add add");
    has(&links, &format!("App method ={store} refresh"));
    has(&links, "App use js::src::ui::App::App::save save");
    has(&links, "App call js::src::ui::App::total total");
    has(&links, "shut call js::src::ui::App::add add");
    has(&links, " call js::src::ui::App::helpers::open open");
    assert!(!links.iter().any(|link| link.contains("fake")));
    assert!(!links.iter().any(|link| link.contains("gone")));
    let parsed = parse("src/ui/App.tsx", text);
    assert!(parsed.imports.iter().any(|import| {
        import.alias == "default" && import.target == "js::src::ui::App::App" && !import.private
    }));
    assert!(parsed.imports.iter().any(|import| {
        import.alias == "*" && import.target == "js::src::ui::types" && !import.private
    }));
}

#[test]
fn broken_source_is_read_to_the_end() {
    let paths = ["src/a.rs", "a.py", "a.cs", "a.tsx"];
    for text in [
        "",
        "fn a( {",
        "impl",
        "use a::{b",
        "}}}",
        "fn x() { a.",
        "struct A { b:",
        "let x = |a",
        "class",
        "def f(",
        "from",
        "from . import",
        "x = [",
        "'",
        "r#\"",
        "#[",
        "a::<",
        "@",
        "class A(\n",
        "for x in",
        "/* /*",
        "'\\",
        "\"\\",
        "impl<T",
        "enum E { A(",
        "ä'ö",
        "$\"{",
        "`${",
        "f'{",
        "export",
        "export default",
        "import {",
        "const",
        "const {a",
        "x =>",
        "(a) =>",
        "namespace",
        "using",
        "class A { B",
        "new",
        "new A {",
        "public",
        "$\"\"\"{{",
        "@\"",
        "</a",
        "`\\ä",
        "type A =",
        "export {",
        "class A { @",
        "var a =",
        "export * from",
        "\u{feff}x",
    ] {
        for path in paths {
            parse(path, text);
        }
    }
    // Every prefix of real source must also parse.
    let rust = include_str!("../review.rs");
    let python = include_str!("../../tests/claude_coding_benchmark.py");
    let script = r#"import { a, b as c } from "./mod.js";
export default class Box<T> extends Base implements Shape {
  #items: T[] = [];
  static count = 0;
  constructor(private readonly name: string) { super(); }
  get size(): number { return this.#items.length; }
  async *each(filter = (x: T) => !!x) { for (const x of this.#items) if (filter(x)) yield x; }
  @logged render() { return `<p class="${this.name}">${this.size > 1 ? "many" : "one"}</p>`; }
}
export const parse = (text) => text.split(/\s+\/*/g).map(s => ({ s, n: s.length }));
function* ids() { let i = 0; while (true) yield i++; }
type Pair<K, V> = { key: K; value: V } | null;
interface Shape { size: number; }
const view = <div onClick={() => parse("a b")}>{items.map(x => <Item key={x} />)}</div>;
/* a comment with } and ` inside */ // and a line comment with {
export { ids, view as View };
"#;
    for text in [rust, python, script] {
        let text: String = text.chars().take(6000).collect();
        for (end, _) in text.char_indices().step_by(11) {
            for path in paths {
                parse(path, &text[..end]);
            }
        }
    }
}

#[test]
fn any_character_can_follow_a_short_php_tag() {
    for text in [
        "<?été(); function helper() {}",
        "<? é(); function helper() {}",
        "<?PHP function helper() {}",
    ] {
        definition(&parse("a.php", text), "helper");
    }
    // Text that is no code at all.
    parse("a.php", "<?éé");
}

#[test]
fn php_namespaces_classes_and_hooks_are_followed() {
    let text = r#"<?php
/**
 * Sends the newsletter.
 */

namespace Shop\Mail;

use Shop\Store\Orders;
use Shop\Store\{Customer, Archive as Old};

/** Sends mail about orders. */
final class Sender extends Base implements Notifies
{
    use Logs;

    const LIMIT = 10;
    private ?Orders $orders = null;

    public function __construct(private Customer $customer, Old $old)
    {
        $this->orders = new Orders();
        add_action('save_post', [$this, 'on_save'], 10, 2);
        add_filter('the_content', 'Shop\Mail\decorate');
    }

    /** Runs after a post is saved. */
    public function on_save(int $id): void
    {
        // Don't send twice.
        $tag = '?>';
        $order = $this->orders->find($id);
        $order->close();
        $this->customer->notify("Saved {$id}");
        self::log('saved' . $id);
        parent::boot();
        $mail = Orders::latest();
        $text = <<<TEXT
            render() is not code
            TEXT;
        $callback = fn(Customer $who) => $who->greet();
        do_action('mail_sent', $id);
    }

    public static function log(string $text): void {}
}

function decorate($content)
{
    return helper($content);
}

if (!function_exists('helper')) {
    function helper($content) { return $content; }
}
?>
<html><?php echo $title; ?></html>
"#;
    let parsed = parse("wp-content/plugins/shop/mail.php", text);
    assert_eq!(parsed.doc, "Sends the newsletter.");
    let sender = definition(&parsed, "Sender");
    assert_eq!(
        (sender.scope.as_str(), sender.kind),
        ("php::Shop::Mail", "class")
    );
    assert_eq!(sender.doc, "Sends mail about orders.");
    assert_eq!(
        definition(&parsed, "on_save").doc,
        "Runs after a post is saved."
    );
    assert_eq!(definition(&parsed, "on_save").kind, "method");
    assert_eq!(
        definition(&parsed, "orders").returns,
        "php::Shop::Store::Orders"
    );
    assert_eq!(definition(&parsed, "customer").kind, "field");
    assert_eq!(definition(&parsed, "LIMIT").kind, "field");
    assert_eq!(definition(&parsed, "helper").scope, "php::Shop::Mail");
    let hook = definition(&parsed, "save_post");
    assert_eq!((hook.scope.as_str(), hook.kind), ("php::hook", "hook"));
    let links = links("wp-content/plugins/shop/mail.php", text);
    let class = "php::Shop::Mail::Sender";
    has(&links, "Sender implements ~Base Base");
    has(&links, "Sender implements ~Notifies Notifies");
    has(&links, "Sender implements ~Logs Logs");
    has(&links, "__construct call php::Shop::Store::Orders Orders");
    has(&links, &format!("save_post method ={class} on_save"));
    has(
        &links,
        "the_content call php::Shop::Mail::decorate decorate",
    );
    has(&links, &format!("on_save method ={class} .orders find"));
    has(
        &links,
        &format!("on_save method ={class} .orders .find() close"),
    );
    has(&links, &format!("on_save method ={class} .customer notify"));
    has(&links, &format!("on_save method ={class} log"));
    has(&links, &format!("on_save method ={class} base boot"));
    has(
        &links,
        "on_save call php::Shop::Store::Orders::latest latest",
    );
    has(&links, "on_save method =php::Shop::Store::Customer greet");
    has(&links, "on_save call php::hook::mail_sent mail_sent");
    has(&links, "decorate call php::Shop::Mail::helper helper");
    has(&links, " call ~function_exists function_exists");
    assert!(!links.iter().any(|link| link.contains("render")));
    assert!(!links.iter().any(|link| link.contains("title")));
}
