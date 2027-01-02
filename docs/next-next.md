# 1. --dir option

add support for `--dir` option, overriding the locations for `--spec` discovery
allow `--spec` to be relative and build it on `--dir`, so user can have a spec dir like so:

```
# ~/.config/dotfiles/provision
update.toml
install.toml
dev.toml
```

and select required spec like this: `cmdag --dir ~/.config/dotfiles/provision --spec dev`
notice that `.toml` is optional and should be inferred
this way almost entire command can be made into an alias and become quite convenient: `cmd --spec dev <pattern>`

with this in place we can get rid of fixed locations for spec discovery and just default `--dir` to current working dir

# 2. progressbar based on commands

instead of reporting progress on tasks, let's base it on commands
this would also affect the counter in the header

# 3. architectural split

i'm not quite familiar with the codebase (llm wrote all of it of my specs), but it seems to me that a good architectural split would be engine+ui; currently we have two ui options (plain and tui), and i would like to add json option (just for funzies). to allow painless addition of new ui options engine needs to start streaming events (if it doesn't already), and ui just consumes them and renders how it sees fit. so json ui is basically just raw events in json format. events should cover every need of existing ui's, including truncated output

engine doesn't need to accept any input from the ui, tui can handle toggles internally; so the engine always streams data for tree view and outputs and tui decides whether to display those

output streaming can be tricky, i suggest we only stream new output lines from the engine and ui decides how to draw them – plain ignores them completely, json prints every new line and tui renders truncated blocks

# 4. column alignment

timers and counters aren't pushed all the way to the right (where the headers stops):

```
[5/5] 01a2d54b-3163-7392-a84a-f172a4d53a61 · ~/.config/dotfiles/provision/tasks/update.toml
―――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――――
– apt                                                                       0.0s
✔ brew                                                                  4/4 8.1s
– docker                                                                    0.0s
✔ mas                                                                   2/2 0.4s
✔ zinit                                                                 1/1 2.9s
```

this may be happening if timer column is left-aligned, it should be aligned to the right and resized to just be wide enough to contain all the timers, so that counters stick to the timers

it would also improve readability a bit if there were 2 spaces between counters and timers instead of just one
