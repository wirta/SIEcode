namespace Drizzle;

/// <summary>Draws the rain: streaks that move with the wind, and ripples where they land.</summary>
public sealed class Renderer
{
    private const int RippleSegments = 4;

    private readonly float[] _streaks;
    private readonly int _rippleVertices;
    private int _frames;

    public Renderer(int streaks)
    {
        _streaks = new float[streaks];
        _rippleVertices = RippleSegments * 2;
    }

    public int Frames => _frames;

    public void Draw(Settings settings, RainEffect effect)
    {
        UpdateStreaks(_frames / 60f, settings.WindStrength);
        effect.Apply(settings);
        _frames++;
    }

    private void UpdateStreaks(float time, int wind)
    {
        for (var i = 0; i < _streaks.Length; i++)
        {
            _streaks[i] = (_streaks[i] + wind * 0.01f + i % 3 * 0.002f) % 1f;
        }
    }

    private void OldSplash(int count)
    {
        for (var i = 0; i < count && i < _streaks.Length; i++)
        {
            _streaks[i] = 0;
        }
    }
}
