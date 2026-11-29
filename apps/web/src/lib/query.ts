import { configureApi, getMeQueryKey, isProblem } from '@tuttofare/api'
import { QueryClient } from '@tanstack/react-query'

export const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 30_000,
      // A 4xx will not fix itself on retry.
      retry: (count, error) => !(isProblem(error) && error.status < 500) && count < 2,
    },
  },
})

configureApi({
  // Any 401 means the session is gone: drop the cached user so the guard sends people to sign in.
  onUnauthorized: (request) => {
    if (!new URL(request.url).pathname.endsWith('/auth/me')) {
      queryClient.setQueryData(getMeQueryKey(), null)
    }
  },
})
