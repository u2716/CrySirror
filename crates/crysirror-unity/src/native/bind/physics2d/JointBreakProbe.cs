// SPDX-License-Identifier: MPL-2.0
// Managed listener for the installed Physics2DModule regression.
using UnityEngine;

public sealed class JointBreakProbe : MonoBehaviour
{
    public int calls;
    public Joint2D seen;
    public bool wasEnabled;
    public float forceX;

    void OnJointBreak2D(Joint2D joint)
    {
        calls++;
        seen = joint;
        wasEnabled = joint.enabled;
        forceX = joint.reactionForce.x;
    }
}

#if !LEGACY_JOINT_BREAK
public sealed class JointBreakRedirectProbe : MonoBehaviour
{
    public int calls;

    void OnJointBreak2D(Joint2D joint)
    {
        calls++;
        joint.breakAction = joint.breakAction == JointBreakAction2D.Destroy
            ? JointBreakAction2D.Disable : JointBreakAction2D.Ignore;
    }
}
#endif
