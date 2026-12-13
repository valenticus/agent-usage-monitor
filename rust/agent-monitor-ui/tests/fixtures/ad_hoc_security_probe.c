#include <CoreFoundation/CoreFoundation.h>
#include <Security/Security.h>
#include <stdio.h>

int main(void) {
    SecCodeRef self = NULL;
    SecRequirementRef requirement = NULL;
    CFDictionaryRef information = NULL;
    OSStatus status = SecCodeCopySelf(kSecCSDefaultFlags, &self);
    fprintf(stderr, "SecCodeCopySelf=%d\n", (int)status);
    if (status != errSecSuccess || self == NULL) return 10;

    status = SecCodeCopyDesignatedRequirement(self, kSecCSDefaultFlags, &requirement);
    fprintf(stderr, "SecCodeCopyDesignatedRequirement=%d\n", (int)status);
    if (status != errSecSuccess || requirement == NULL) return 11;

    status = SecCodeCopySigningInformation(self, kSecCSSigningInformation, &information);
    fprintf(stderr, "SecCodeCopySigningInformation=%d\n", (int)status);
    if (status != errSecSuccess || information == NULL) return 12;

    CFTypeRef identifier = CFDictionaryGetValue(information, kSecCodeInfoIdentifier);
    CFTypeRef unique = CFDictionaryGetValue(information, kSecCodeInfoUnique);
    fprintf(stderr, "kSecCodeInfoIdentifier_type=%lu present=%d\n",
            identifier ? (unsigned long)CFGetTypeID(identifier) : 0UL, identifier != NULL);
    fprintf(stderr, "kSecCodeInfoUnique_type=%lu present=%d\n",
            unique ? (unsigned long)CFGetTypeID(unique) : 0UL, unique != NULL);
    if (identifier == NULL || CFGetTypeID(identifier) != CFStringGetTypeID()) return 13;
    if (unique == NULL || CFGetTypeID(unique) != CFDataGetTypeID()) return 14;

    CFIndex length = CFDataGetLength((CFDataRef)unique);
    const UInt8 *bytes = CFDataGetBytePtr((CFDataRef)unique);
    if (length != 20 || bytes == NULL) return 15;
    for (CFIndex index = 0; index < length; index++) printf("%02x", bytes[index]);
    putchar('\n');

    CFRelease(information);
    CFRelease(requirement);
    CFRelease(self);
    return 0;
}
