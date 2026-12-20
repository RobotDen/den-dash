# The template language

A card's face is a template. It is a tree of Den Dash's own widgets, described in
[packs: cards](packs.md#cards), whose text binds values from the card's data. Scene rules and ledger rules use the same
expressions to decide when they match. The language is defined by design decision D43.

A template is data, not a program. There are four operations:
- **lookups:** `{{ path }}`;
- **formatters:** a fixed set of pure ones;
- **`each`:** repeats a widget over a list, with a sort key and a limit;
- **conditions:** written in [CEL](https://github.com/google/cel-spec) and held to a cost limit.

Templates have no user-defined functions, no loops other than `each` and CEL's bounded list macros, no network and no
file access. Anything that needs more than this is a component.

## Lookups

`{{ path }}` puts a value from the card's data into text.

- **What a path is:** names (`a`–`z`, `0`–`9`, `_`) and list indexes joined by dots, at most 8 parts. Examples:
  `settings.hour_cycle`, `calendar.events.0.title`.
- **Where it starts:** at one of the names listed under [bindings](packs.md#bindings), such as `settings`, `now`,
  `list`, a capability's id, `source`, or `item` inside a list.
- **When a value is missing:** it renders as empty text, never as an error.

## Formatters

A binding can pipe its value through formatters: `{{ path | formatter argument ... | formatter ... }}`.
An argument is one of:
- a string in double quotes;
- a number;
- `true` or `false`;
- a path.

| Formatter | Does |
|---|---|
| `time` | a time as `14:05`, or with the argument `"12h"`, as `2:05 PM`, in the household's time zone; `"12h-short"` gives `2:05` and `"ampm"` gives `PM`, for a clock that sets them apart |
| `date` | a time (its day in the household's time zone) or a plain date (`2026-12-03`, shown as it is) as `Thursday, 3 December 2026`; with `"short"` as `Thu 3 Dec`, with `"weekday"` as `Thursday`; with `"day"` as the day itself, `2026-12-03`, as an intent takes it, and with `"next-day"` the day after; with `"weekday-short"` as `Thu`, `"day-number"` as `3` and `"month"` as `December 2026` |
| `duration` | a number of seconds as `4:05`, or `1:02:05` from an hour up |
| `number` | a number, optionally with a number of decimal places |
| `plural "one" "many"` | the first word for 1, the second otherwise |
| `truncate n` | at most `n` characters, then an ellipsis |
| `default "text"` | the text, when the value is missing or empty |
| `count` | the length of a list |
| `add n` | a number plus `n` (which may be negative): `{{ item.volume | add 10 }}` |
| `clamp lo hi` | a number held between `lo` and `hi`: `{{ item.volume | add 10 | clamp 0 100 }}` |

That is the whole set. Den Dash refuses an unknown formatter, or a known one given the wrong number of arguments,
when it loads the pack.

## Repeating: `each`

A `list` widget repeats its `item` widget for every entry of the list at `each`:
- inside `item`, `item` names the current entry;
- `sort` takes a path starting with `item`;
- `limit` takes a number or a path, and counts the entries shown: an entry whose `item` has a `when` that is false
  is skipped first;
- `empty` is the text shown when there is nothing to list;
- `plain = true` draws the entries as a column without bullets, and leaves out the "+N more" a list shows when it
  doesn't fit. Use it to pick one entry out (`limit = 1` with a `when` on `item`), or for an outer list whose entries
  are lists themselves. A plain list can't say what it left out, so give it a `limit` that fits the card.

```toml
{ type = "list", each = "list.items", sort = "item.text", limit = "settings.max",
  item = { type = "text", text = "{{ item.text | truncate 40 }}" }, empty = "Nothing on {{ list.name }}" }
```

## Conditions: `when`

Any widget can take a `when` condition. The widget is left out unless the condition holds. A condition is a CEL
expression over the same names a binding can start with:

```toml
when = "settings.show_date"
when = "settings.hour_cycle == \"12h\""
when = "!source.connected"
when = "size(calendar.events) > 0 && calendar.events.exists(e, e.all_day)"
when = "!has(settings.title)"
```

A condition **holds** in these cases:
- it gives `true`;
- for a value that isn't true or false: it is set, non-zero and non-empty. Text, a list or a map counts when it isn't
  empty, and a number when it isn't 0.

**A missing value, an error, or running out of budget counts as false**, so the widget is left out and the card still
renders. This means `!settings.title` is also false when `title` is missing. To ask whether a value is missing, use
`!has(settings.title)`.

CEL brings its standard library:
- comparisons, `&&` `||` `!`, `? :`, `in` and arithmetic;
- `size` and `has`;
- the text functions `contains`, `startsWith` and `endsWith`;
- the list macros `all`, `exists`, `exists_one`, `map` and `filter`.

Regular expressions (`matches`) are left out.

Den Dash checks names when it loads the pack. It refuses:
- a name that isn't one of the binding roots, or a variable bound by the expression's own `all`, `exists`, `map` or
  `filter`;
- a function the library doesn't have;
- a syntax error. `item` is allowed only
inside a list's `item`.

## Rule matches

Scene rules and ledger rules (when they arrive) match events with the same CEL. Examples:
`event.kind == "presence" && event.person == "ada"`, or `amount > 50 && category == "games"`.

A rule must give exactly `true` or `false`. Any other value, or an error, is reported as an error for that rule, never
treated as a match.

## Limits

A condition is written by whoever wrote the pack, so Den Dash holds every expression to limits. A hostile expression is
refused, or stopped, instead of stalling or crashing the server:

| Limit | Value | Checked |
|---|---|---|
| Length of one expression | 1000 bytes | at load |
| Bracket nesting (`(`, `[`, `{`) | 8 deep | at load, before parsing |
| Brackets in all | 12 | at load, before parsing |
| Comments (`//`) | not allowed | at load, before parsing |
| Unary operators in a row (`!`, `-`) | 4 | at load, before parsing |
| Conditional (`? :`) operators | 8 | at load, before parsing |
| Depth of the parsed expression | 64 levels | at load |
| Loop iterations in one evaluation (`all`, `exists`, `map`, `filter`, nested ones counted together) | 10 000 | while evaluating |
| Time for all of one card's conditions together | 100 ms of CPU time | while evaluating |

**Why CPU time.** The time limit bounds the work a card's conditions do, so it counts the CPU time the rendering
thread spends, not time on the clock. A busy machine that holds the thread back for a moment (a Raspberry Pi doing
something else, a crowded CI runner) doesn't use up a card's budget: measured on the clock, such a pause once made a
chores card's conditions count as false, and the card came back without its list.

**Why the checks before parsing.** The CEL parser recurses for every level of nesting. A few dozen nested brackets
are enough to exhaust a thread's stack, and a stack overflow ends the process rather than returning an error. So
Den Dash refuses deep nesting before the parser sees it. That check counts brackets everywhere, strings included, so
no quoting can hide them. It also caps the total number of brackets, because a closing bracket inside a string could
otherwise make the nesting look shallower than it is. Comments are refused, because one placed between unary
operators would hide a long run of them. On top of that, Den Dash runs the parser on a thread with a large stack of
its own. Because the parsed expression's depth is capped, evaluating it stays shallow on any thread.

The tests try hostile expressions against these limits (`src/expr.rs`):
- 200 nested brackets, `!` or `-`: refused at load;
- nesting hidden behind a raw string, a comment, or closing brackets inside a string: refused at load;
- 50 chained conditionals: refused at load;
- five nested ten-item loops (100 000 iterations): stopped at the budget in well under a second;
- text concatenated inside nested loops: stopped at the budget;
- an expression just inside the limits: evaluates on a 2 MiB thread.

The view itself has limits too:

| Limit | Value |
|---|---|
| Nesting depth of a template | 12 levels |
| Widgets in one rendered card | 1000 |
| Characters in one rendered text | 2000 |
| Entries one `list` repeats, whatever its `limit` says | 200 |

## Output is text, escaped where it is drawn

A rendered card is a view tree of plain data, and every string in it is text, never markup.
- The JSON API serves the tree as JSON strings.
- The server's HTML renderer escapes every text and badge before it writes it into the page.

So a value such as `<script>` in a calendar title shows up as those characters. It never becomes markup.
