// SPDX-License-Identifier: MPL-2.0
using System;
using System.Runtime.InteropServices;

public static class InteriorStores
{
    struct Pair { public int[] Items; public int Tag; }
    struct State { public int Count; public Pair Data; public float Fraction; }
    [StructLayout(LayoutKind.Explicit)]
    struct Overlay {
        [FieldOffset(0)] public int All;
        [FieldOffset(1)] public byte Second;
    }
    class Holder { public State First, Second; public Overlay Word; }
    static Holder root;

    public static void Seed() { root = new Holder(); }
    public static void Tick(int n) { root.First.Count = n; }
    public static int Count() { return root.First.Count; }
    static void Save(ref State state, Pair data) { state.Data = data; }
    public static void Publish(int n) {
        var data = new Pair { Items = new int[] { n }, Tag = 9 };
        Save(ref root.First, data);
        data.Tag = 0;
        data.Items = null;
    }
    public static int[] Items() { return root.First.Data.Items; }
    public static int Read() { return root.First.Data.Tag + Items()[0]; }
    public static void Clear() { Save(ref root.First, default(Pair)); }
    static void Patch(ref Overlay word, byte n) { word.Second = n; }
    public static void Main() {
        Seed();
        State local = default(State);
        for (int i = 1; i <= 5; ++i) {
            Tick(i);
            Publish(i * 10);
            Save(ref local, root.First.Data);
            Save(ref root.Second, local.Data);
            Clear();
            local.Data.Tag = -1;
            root.First.Fraction = (float)(16777216.0 + i);
            root.Word.All = 0x12345678;
            Patch(ref root.Word, (byte)i);
            Console.WriteLine(Count() + root.Second.Data.Items[0] + root.Second.Data.Tag);
            Console.WriteLine(root.Word.All);
            Console.WriteLine((int)root.First.Fraction);
        }
    }
}
