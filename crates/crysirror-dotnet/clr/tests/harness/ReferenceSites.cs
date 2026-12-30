// SPDX-License-Identifier: MPL-2.0
using System;

public static class ReferenceSites {
    class Target {
        public int Number;
        public int Identity() { return base.GetHashCode(); }
        public override int GetHashCode() { return Number; }
        public int Sum(int a, int b) { return a + Number * b; }
    }
    static Target retained;
    public static void Seed() { retained = new Target { Number = 7 }; }
    public static int Read() { return retained.Identity(); }
    public static bool Empty(object value) { return value == null; }
    public static bool Present(object value) { return value != null; }
    static int Virtual(object value) { return value.GetHashCode(); }
    static int Sum(int a, int b) { return a - b; }
    static int Invoke(Func<int, int, int> op, int a, int b) { return op(a, b); }

    public static void Main() {
        Seed();
        int saved = Read();
        var other = new Target();
        Func<int, int, int> a = retained.Sum, b = other.Sum, c = Sum;
        int score = 0;
        for (int i = 0; i < 60; i++) {
            retained.Number = i;
            other.Number = -i;
            object value = i % 2 == 0 ? retained : null;
            if (Empty(value) == Present(value)) throw new Exception();
            if (Read() != saved) throw new Exception();
            if (Virtual(i % 2 == 0 ? retained : other) != (i % 2 == 0 ? i : -i))
                throw new Exception();
            score += Invoke(i % 3 == 0 ? a : (i % 3 == 1 ? b : c), i, 9);
        }
        Console.WriteLine(score);
        Console.WriteLine(Virtual((object)31));
        try { Virtual(null); }
        catch (NullReferenceException) { Console.WriteLine(65); }
    }
}
