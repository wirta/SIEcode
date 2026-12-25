using System.Reflection;
using Drizzle;
using Drizzle.Checks;

Console.WriteLine($"Checking session {Host.Session}");
var failed = 0;

Check("scene loads", () => Scene.Load() is not null);
Check("a frame draws", () =>
{
    var scene = Scene.Load();
    scene.Draw();
    return scene.Renderer.Frames == 1 && scene.Rain.StreakScale > 1;
});
Check("streaks move with the wind", () =>
{
    var renderer = new Renderer(4);
    Reflect.Call(renderer, "UpdateStreaks", 1f, 2);
    return Reflect.Field<float[]>(renderer, "_streaks")[0] > 0;
});
Check("ripples have two vertices per segment", () =>
    Reflect.Field<int>(new Renderer(4), "_rippleVertices") == 8);

return failed == 0 ? 0 : 1;

void Check(string name, Func<bool> check)
{
    try
    {
        if (check())
        {
            Console.WriteLine("ok: " + name);
            return;
        }
        Console.WriteLine("FAILED: " + name);
    }
    catch (Exception error)
    {
        var cause = error is TargetInvocationException { InnerException: { } inner } ? inner : error;
        Console.WriteLine($"FAILED: {name}: {cause.GetType().Name}: {cause.Message}");
    }
    failed++;
}
