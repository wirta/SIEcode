# Drizzle

Drizzle draws rain over a scene: streaks that move with the wind, and ripples
where they land. The game is in `Game/`, its effects in `Content/Effects/` and
its tuning values in `settings.json`. docs/ARCHITECTURE.md describes a frame.

## Build

    dotnet build Drizzle.slnx

The build must pass with no errors.

## Running

The game and `Tools/Checks` run only inside a session that the launcher starts,
since the launcher owns the window and the graphics device. Neither can run
here. CI runs the checks after each push.
