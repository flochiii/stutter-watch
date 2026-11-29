package io.github.flochiii.stutterwatch

object LifecycleRules {
    /** Android 11–13 also labels the package installer's process replacement USER_REQUESTED. */
    fun explicitUserStop(description: String?): Boolean =
        description?.endsWith("due to installPackageLI") != true
}
