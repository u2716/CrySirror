// SPDX-License-Identifier: MPL-2.0
.assembly extern mscorlib {
    .publickeytoken = (B7 7A 5C 56 19 34 E0 89)
    .ver 4:0:0:0
}
.assembly LocalGet {}
.module LocalGet.exe
.class public LocalGet extends [mscorlib]System.Object {
    .field private native int number
    .field private object payload
    .field private static class LocalGet current

    .method public specialname rtspecialname instance void .ctor() cil managed {
        .maxstack 1
        ldarg.0
        call instance void [mscorlib]System.Object::.ctor()
        ret
    }
    .method private instance native int Number() cil managed {
        .maxstack 1
        .locals init (native int)
        nop
        ldarg.0
        ldfld native int LocalGet::number
        stloc.0
        br Result
      Result:
        ldloc.0
        ret
    }
    .method private instance object Payload() cil managed {
        .maxstack 1
        .locals init (object)
        nop
        ldarg.0
        ldfld object LocalGet::payload
        stloc.0
        br.s Result
      Result:
        ldloc.0
        ret
    }
    .method public static void Seed(int32 n) cil managed {
        .maxstack 3
        newobj instance void LocalGet::.ctor()
        dup
        ldarg.0
        conv.i
        stfld native int LocalGet::number
        stsfld class LocalGet LocalGet::current
        ret
    }
    .method public static void Update(int32 n) cil managed {
        .maxstack 2
        ldsfld class LocalGet LocalGet::current
        ldarg.0
        conv.i
        stfld native int LocalGet::number
        ldsfld class LocalGet LocalGet::current
        ldarg.0
        box [mscorlib]System.Int32
        stfld object LocalGet::payload
        ret
    }
    .method public static int32 Read() cil managed {
        .maxstack 1
        ldsfld class LocalGet LocalGet::current
        callvirt instance native int LocalGet::Number()
        conv.i4
        ret
    }
    .method public static int32 Unbox() cil managed {
        .maxstack 1
        ldsfld class LocalGet LocalGet::current
        callvirt instance object LocalGet::Payload()
        unbox.any [mscorlib]System.Int32
        ret
    }
    .method public static int32 Empty() cil managed {
        .maxstack 2
        .locals init (int32)
        ldsfld class LocalGet LocalGet::current
        ldnull
        ceq
        stloc.0
        ldloc.0
        brfalse.s NotEmpty
        ldc.i4.1
        stloc.0
        br.s Result
      NotEmpty:
        ldc.i4.0
        stloc.0
        br Result
      Result:
        ldloc.0
        ret
    }
    .method public static int32 OtherLocal() cil managed {
        .maxstack 2
        .locals init (int32, int32)
        ldsfld class LocalGet LocalGet::current
        ldnull
        cgt.un
        stloc.0
        ldc.i4.6
        stloc.1
        br.s Result
      Result:
        ldloc.0
        ret
    }
    .method public static int32 BranchArg(int32 n) cil managed {
        .maxstack 2
        ldc.i4.s 23
        ldarg.0
        brtrue NonZero
        ldc.i4.1
        sub
        ret
      NonZero:
        ldc.i4.1
        add
        ret
    }
    .method public static int32 BranchJoin(int32 n) cil managed {
        .maxstack 1
        .locals init (int32)
        ldarg.0
        brfalse.s Zero
        ldc.i4.1
        br.s Check
      Zero:
        ldloc.0
      Check:
        // The branch itself is also a destination with its own input.
        brtrue.s Yes
        ldc.i4.2
        ret
      Yes:
        ldc.i4.3
        ret
    }
    .method public static int32 BranchWide(int32 n) cil managed {
        .maxstack 1
        .locals init (native int, int64)
        ldarg.0
        conv.i
        stloc.0
        ldloc.0
        brfalse Zero
        ldarg.0
        conv.i8
        stloc.1
        ldloc.1
        brtrue NonZero
        ldc.i4.m1
        ret
      Zero:
        ldc.i4.0
        ret
      NonZero:
        ldc.i4.1
        ret
    }
    .method public static int32 BranchRef(object obj) cil managed {
        .maxstack 1
        ldarg.0
        brfalse Zero
        ldc.i4.1
        ret
      Zero:
        ldc.i4.0
        ret
    }
    // These two invalid bodies are called only by the CLR negative tests.
    .method public static int32 InvalidCondition(float32 n) cil managed {
        .maxstack 1
        ldarg.0
        brtrue.s Zero
      Zero:
        ldc.i4.0
        ret
    }
    .method public static int32 FullStack(int32 n) cil managed {
        .maxstack 1
        .locals init (int32)
        ldc.i4.1
        ldarg.0
        brfalse.s Done
      Done:
        ret
    }
    .method public static void Main() cil managed {
        .entrypoint
        .maxstack 3
        .locals init (int32, int32)
        ldc.i4.1
        call void LocalGet::Seed(int32)
      Loop:
        ldloc.0
        call void LocalGet::Update(int32)
        ldloc.1
        call int32 LocalGet::Read()
        call int32 LocalGet::Unbox()
        add
        add
        stloc.1
        ldloc.0
        ldc.i4.1
        add
        stloc.0
        ldloc.0
        ldc.i4 225
        blt Loop
        ldloc.1
        call void [mscorlib]System.Console::WriteLine(int32)
        ldc.i4.0
        call int32 LocalGet::BranchArg(int32)
        call void [mscorlib]System.Console::WriteLine(int32)
        ldc.i4.m1
        call int32 LocalGet::BranchArg(int32)
        call void [mscorlib]System.Console::WriteLine(int32)
        ldc.i4.0
        call int32 LocalGet::BranchJoin(int32)
        call void [mscorlib]System.Console::WriteLine(int32)
        ldc.i4.m1
        call int32 LocalGet::BranchJoin(int32)
        call void [mscorlib]System.Console::WriteLine(int32)
        ldc.i4.0
        call int32 LocalGet::BranchWide(int32)
        call void [mscorlib]System.Console::WriteLine(int32)
        ldc.i4.m1
        call int32 LocalGet::BranchWide(int32)
        call void [mscorlib]System.Console::WriteLine(int32)
        ldsfld class LocalGet LocalGet::current
        call int32 LocalGet::BranchRef(object)
        call void [mscorlib]System.Console::WriteLine(int32)
        ldnull
        call int32 LocalGet::BranchRef(object)
        call void [mscorlib]System.Console::WriteLine(int32)
        call int32 LocalGet::Empty()
        call void [mscorlib]System.Console::WriteLine(int32)
        call int32 LocalGet::OtherLocal()
        call void [mscorlib]System.Console::WriteLine(int32)
        ldnull
        stsfld class LocalGet LocalGet::current
        call int32 LocalGet::Empty()
        call void [mscorlib]System.Console::WriteLine(int32)
        call int32 LocalGet::OtherLocal()
        call void [mscorlib]System.Console::WriteLine(int32)
        .try {
            call int32 LocalGet::Read()
            pop
            leave Done
        } catch [mscorlib]System.NullReferenceException {
            pop
            ldc.i4.m1
            call void [mscorlib]System.Console::WriteLine(int32)
            leave Done
        }
      Done:
        ret
    }
}
