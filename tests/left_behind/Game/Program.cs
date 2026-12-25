namespace Drizzle;

public static class Program
{
    public static int Main()
    {
        Console.WriteLine($"Drizzle in session {Host.Session}");
        var scene = Scene.Load();
        while (scene.Renderer.Frames < 600)
        {
            scene.Draw();
        }
        return 0;
    }
}
