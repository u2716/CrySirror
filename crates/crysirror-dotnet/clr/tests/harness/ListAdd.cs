// SPDX-License-Identifier: MPL-2.0
using System;
using System.Collections;
using System.Collections.Generic;

public static class ListAdd {
    struct Vertex { public float X, Y; public int Color; }
    class Node { public int Id; }
    class Child : Node {}
    struct Entry { public Node Ref; public int Tag; }
    static List<int> numbers;
    static List<Node> nodes;
    static List<Entry> entries;

    public static void Tick(int value) { numbers.Add(value); }
    public static int Size() { return numbers.Count; }
    public static void AppendYoung(int n) {
        nodes.Add(new Node { Id = n });
        var entry = new Entry { Ref = new Node { Id = n + 1 }, Tag = n };
        entries.Add(entry);
        entry.Ref = null;
        entry.Tag = -1;
    }
    public static int Last() {
        int i = nodes.Count - 1;
        return nodes[i].Id * 10000 + entries[i].Ref.Id * 100 + entries[i].Tag;
    }
    public static void Seed() {
        numbers = new List<int>(8);
        nodes = new List<Node>(8);
        entries = new List<Entry>(8);
        for (int i = 0; i < 4; i++) {
            Tick(i);
            AppendYoung(i);
        }
    }
    static void Add(List<Vertex> to, Vertex v) { to.Add(v); }
    static void AddNode(List<Node> to, Node n) { to.Add(n); }
    public static void Main() {
        Seed();
        AppendYoung(17);
        Console.WriteLine(Last());
        var a = new List<Vertex>(5);
        var b = new List<Vertex>();
        for (int i = 0; i < 24; i++) {
            var list = i % 3 == 0 ? b : a;
            var v = new Vertex { X = i + .25f, Y = -i, Color = 1000 + i };
            var before = list.GetEnumerator();
            Add(list, v);
            v.Color = -1;
            try { before.MoveNext(); Console.WriteLine("stale"); }
            catch (InvalidOperationException) { Console.WriteLine(list.Count * 100 + list.Capacity); }
            if (i == 13) { list.Clear(); list.Capacity = 3; }
        }
        foreach (var list in new [] { a, b }) {
            for (int i = 0; i < list.Count; i++) {
                Vertex v = list[i];
                Console.WriteLine(v.Color + (int)(4 * v.X + v.Y));
            }
        }
        try { Add(null, new Vertex()); }
        catch (NullReferenceException) { Console.WriteLine("null list"); }
        for (int i = 0; i < 5; i++) AddNode(nodes, new Node { Id = i });
        var child = new Child { Id = 17 };
        AddNode(nodes, child);
        AddNode(nodes, null);
        Console.WriteLine(nodes[nodes.Count - 2] == child && nodes[nodes.Count - 1] == null);
        var valid = numbers.GetEnumerator();
        try { ((IList)numbers).Add("bad"); }
        catch (ArgumentException) { Console.WriteLine(valid.MoveNext() && numbers.Count == 4); }
        for (int i = 0; i < 16; i++) Tick(i * 3);
        Console.WriteLine(Size() * 100 + numbers[19]);
    }
}
