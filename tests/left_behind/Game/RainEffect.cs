using System.Numerics;
using Drizzle.Engine;

namespace Drizzle;

/// <summary>Sets the rain effect's parameters for a frame.</summary>
public sealed class RainEffect
{
    private readonly Effect _effect;

    public RainEffect(Effect effect) => _effect = effect;

    public float StreakScale { get; private set; }

    public void Apply(Settings settings)
    {
        StreakScale = settings.StreakLength / 10f;
        _effect.Parameters["Wind"].SetValue(new Vector2(settings.WindStrength, 0));
        _effect.Parameters["Streak"].SetValue(StreakScale);
    }
}
