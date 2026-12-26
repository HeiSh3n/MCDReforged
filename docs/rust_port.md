# Differences from upstream

What MCDR does is meant to be the same. What is known to differ:

**For users**

- The texts of some errors differ, where upstream shows the text of a python exception (e.g. of a metadata that is not valid, or of a file that cannot be read)
- The help of the command line is written by another library, and its layout differs
- `!!MCDR debug thread_dump` shows the python stack of the threads of plugins, and of the threads of MCDR while they run python code. There is no stack trace of the Rust code of a thread
- Two threads are named `AsyncTaskExecutor`: the one of the core, and the one that runs the coroutines of plugins
- Formatting of translations supports `{}`, `{0}`, `{name}`, `!r`, `!s`, `{{` and `}}`, not the format specifications of python like `{:>8}`
- Telemetry is not sent. The telemetry server of upstream collects what upstream runs on, and the data of a port would be taken for the one of upstream there. The `telemetry` option is still read, and does nothing
- The update check compares with the releases of upstream, so it tells when upstream has a newer version than the one that this port follows
- The plugin installer: a plugin without a name is not matched by name, suggestions are sorted, and `mcdreforged pim` without a subcommand prints its help

**For plugin developers**

- `mcdreforged.api.*` is what plugins can use. The internal modules of upstream (like `mcdreforged.mcdr_server`, or `server._mcdr_server`) do not exist. A custom info reactor gets the `ServerInterface` instead of the internal server object
- The classes of the API are implemented in Rust. They can be subclassed, and plugins can keep attributes of their own on the objects, but:
  - child nodes of a command, and the children of an `RTextList`, are copied when they are added: changing them afterwards does not change the parent
  - `RColor`, `RStyle`, `RClickAction` and `RHoverAction` are not python enums: their members are there, iterating over the class is not
  - `RItem`, `RItemClassic` and `RClickEventSingleValue` are not exposed
  - a subclass of `Literal` that overrides the internals of the command parsing is not honoured
  - `Info` is not a dataclass, and a plugin that changes the fields of an info does not change what MCDR does with it
  - `ServerHandler` is not an abstract base class
  - `Metadata.requirements_file` is not exposed
- A `CommandError` that is raised inside a coroutine function of a command callback is logged, not replied to the command source
- Integers of commands are 64-bit
