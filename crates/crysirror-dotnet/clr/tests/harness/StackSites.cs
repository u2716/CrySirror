// SPDX-License-Identifier: MPL-2.0
using System;
using System.Collections.Generic;

public static class StackSites {
    static Stack<List<int>> items;
    public static int Size() { return items.Count; }
    public static void Push(List<int> v) { items.Push(v); }
    public static List<int> Pop() { return items.Pop(); }
    public static List<int> Peek() { return items.Peek(); }
    public static void AddYoung() { Push(new List<int> { 73 }); }
    public static int Top() { return Peek()[0]; }
    public static void Seed() {
        items = new Stack<List<int>>(6);
        for (int i = 0; i < 4; i++) {
            AddYoung();
            if (Size() != 1 || Top() != 73 || Peek() != Pop()) throw new Exception();
        }
    }
    static void Release(List<int> v, Action edit) {
        if (Size() > 0 && Peek() == v) throw new Exception();
        edit();
        Push(v);
    }
    static void ChangeStack() {
        items = new Stack<List<int>>();
        for (int i = 0; i < 9; i++) Push(new List<int> { i });
    }
    static void CheckSnapshots() {
        var a = new List<int> { 11 };
        Push(a);
        var cursor = items.GetEnumerator();
        if (Peek() != a || Size() != 1 || !cursor.MoveNext() || cursor.Current != a) throw new Exception();
        Push(null);
        try { cursor.MoveNext(); throw new Exception(); }
        catch (InvalidOperationException) { Console.WriteLine(Size()); }
        var another = items.GetEnumerator();
        if (Peek() != null || Pop() != null) throw new Exception();
        try { another.MoveNext(); throw new Exception(); }
        catch (InvalidOperationException) { Console.WriteLine(Top()); }
        var b = new List<int> { 42 };
        Release(b, ChangeStack);
        Console.WriteLine(Size());
        if (Pop() != b) throw new Exception();
        while (Size() != 0) Console.WriteLine(Pop()[0]);
        try { Pop(); throw new Exception(); }
        catch (InvalidOperationException) { Console.WriteLine(Size()); }
        try { Peek(); throw new Exception(); }
        catch (InvalidOperationException) { Console.WriteLine(Size()); }
        items = null;
        try { Push(a); throw new Exception(); }
        catch (NullReferenceException) { Console.WriteLine(17); }
    }
    struct Pair { public int X; public object Tag; }
    static void CheckValues() {
        var numbers = new Stack<int>();
        var records = new Stack<Pair>();
        for (int i = 0; i < 9; ++i) {
            numbers.Push(i);
            records.Push(new Pair { X = i, Tag = new object() });
            if (numbers.Count != i + 1 || records.Count != i + 1) throw new Exception();
        }
        while (numbers.Count > 0) {
            int top = numbers.Peek();
            Pair first = records.Peek();
            first.X = -1;
            Pair second = records.Pop();
            if (first.Tag != second.Tag || top != second.X || numbers.Pop() != top) throw new Exception();
            Console.WriteLine(top);
        }
    }
    public static void Main() {
        Seed();
        CheckSnapshots();
        CheckValues();
    }
}
