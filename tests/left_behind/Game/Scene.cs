using Drizzle.Engine;

namespace Drizzle;

/// <summary>What a frame draws, loaded from the project's files.</summary>
public sealed class Scene
{
    private Scene(Settings settings, RainEffect rain)
    {
        Settings = settings;
        Rain = rain;
        Renderer = new Renderer(settings.StreakLength * 8);
    }

    public Settings Settings { get; }

    public RainEffect Rain { get; }

    public Renderer Renderer { get; }

    public static Scene Load() =>
        new(Settings.Load(Paths.SettingsFile), new RainEffect(Effect.Load(Paths.EffectFile("Rain"))));

    public void Draw() => Renderer.Draw(Settings, Rain);
}
