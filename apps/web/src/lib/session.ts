import { getMe, getMeQueryKey, isProblem, type User } from '@tuttofare/api'
import { queryOptions, useQuery } from '@tanstack/react-query'
import { queryClient } from './query'

const currentUserOptions = queryOptions<User | null>({
  queryKey: getMeQueryKey(),
  // 401 is an answer here ("signed out"), not a failure.
  queryFn: async ({ signal }) => {
    try {
      const { data } = await getMe({ signal, throwOnError: true })
      return data
    } catch (error) {
      if (isProblem(error) && error.status === 401) return null
      throw error
    }
  },
})

/** The signed-in user: `undefined` while loading, `null` when signed out. */
export function useCurrentUser(): User | null | undefined {
  const { data, error } = useQuery(currentUserOptions)
  if (error) throw error
  return data
}

export function setCurrentUser(user: User | null) {
  queryClient.setQueryData(currentUserOptions.queryKey, user)
}
