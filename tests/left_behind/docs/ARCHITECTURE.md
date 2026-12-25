# Architecture

## A frame

`Scene.Load` reads `settings.json` into `Settings` and loads
`Content/Effects/Rain.fx`. Each frame `Renderer.Draw` moves the streaks with the
wind in `UpdateStreaks`, then `RainEffect.Apply` sets the effect's parameters.

## Ripples

A ripple is a ring of `RippleSegments` segments with two vertices each.
`_rippleVertices` is the vertex count of the ripple mesh.

## Settings

| Key | Meaning |
|---|---|
| StreakLength | Length of a streak, in tenths of the effect's streak unit |
| WindStrength | How fast the wind moves the streaks sideways |
| RainDensity | How much of the screen the streaks cover |

## Checks

`Tools/Checks` drives the game in a launcher session and checks its inner state.
