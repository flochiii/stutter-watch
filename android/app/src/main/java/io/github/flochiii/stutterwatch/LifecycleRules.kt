package io.github.flochiii.stutterwatch

object LifecycleRules {
    fun ecoSleep(energy: Energy, interactive: Boolean, screenOffAt: Long, now: Long): Boolean =
        energy == Energy.Eco && !interactive && screenOffAt > 0 && now >= screenOffAt && now - screenOffAt >= 30_000
    /** Android 11–13 also labels the package installer's process replacement USER_REQUESTED. */
    fun explicitUserStop(description: String?): Boolean =
        description?.endsWith("due to installPackageLI") != true
}
